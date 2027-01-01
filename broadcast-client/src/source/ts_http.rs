//! Adapter over [`crate::tshttp::TsHttpClient`].

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;

use http::{HeaderMap, StatusCode};

use url::Url;

use crate::error::TransportError;
use crate::tshttp::TsHttpClient;
use crate::tshttp::TsHttpConfig as TsConfig;
use broadcast_common::clock33::PCR_TIMESCALE;
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};
use transmux::{DemuxEvent, DiscontinuityKind, TrackSpec};

use mpeg_ts::pid::Pid;

use crate::source::fetch::retry::{RefusedCapture, retry_after};
use crate::source::ts_http_hold::{DeclaredStreams, HoldLimits, StreamKind};
use crate::{Event, Status};
use broadcast_core::stage::Instant;
use broadcast_core::units::MICROS_PER_SEC;
use core::time::Duration;

#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "the queue carries a whole Event in place so no sample pays an allocation; the control variants are small"
)]
pub(crate) enum Item {
    Event(Event),
    ClockJump,
    Rejoin(TrackId),
}

struct HoldState {
    started: Instant,
    bytes: usize,
    quiet_bytes: usize,
    first_pts: BTreeMap<TrackId, i64>,
    span_us: u64,
    settle_from: Instant,
    settle_base_span_us: u64,
}

fn to_27mhz(ticks: u64, clock_hz: Timescale) -> u64 {
    rescale_u64(ticks, clock_hz, PCR_TIMESCALE, Rounding::TowardZero)
}

/// Adapter around the TS-over-HTTP client.
pub struct TsHttpSource {
    ts: TsHttpClient,
    url: Url,
    events: VecDeque<Item>,
    tracks: BTreeMap<TrackId, TrackSpec>,
    tracks_dirty: bool,
    conn_connected: bool,
    conn_seen_first_sample: bool,
    connection_count: u32,
    stalled: bool,
    failure_announced: bool,
    caller_actions: VecDeque<crate::tshttp::Action>,
    pcrs: PcrsOfRead,
    now: Instant,
    declared: Option<DeclaredStreams>,
    expected: BTreeMap<Pid, StreamKind>,
    resolved: BTreeSet<Pid>,
    hold: Option<HoldState>,
    held: VecDeque<Item>,
    hold_limits: HoldLimits,
    max_retry_after: Duration,
    max_refused_reason_bytes: usize,
    refused: Option<RefusedCapture>,
}

/// The PCRs one read carried. Programmes have clocks of their own, so only those of the PID seen
/// last are kept.
#[derive(Default)]
struct PcrsOfRead {
    pid: Option<Pid>,
    ticks: Vec<u64>,
}

impl PcrsOfRead {
    fn clear(&mut self) {
        self.ticks.clear();
    }

    fn push(&mut self, pid: Option<Pid>, ticks: u64) {
        if self.pid != pid {
            self.ticks.clear();
            self.pid = pid;
        }
        self.ticks.push(ticks);
    }
}

impl TsHttpSource {
    #[cfg(test)]
    fn new(url: Url, config: TsConfig, now: Instant, hold_limits: HoldLimits) -> Self {
        Self::with_seed(url, config, now, now.as_micros(), hold_limits).expect("valid test config")
    }

    /// Create a source whose retry jitter is drawn from `seed`.
    ///
    /// The session passes a seed mixed from its own `now`, so that two sessions opened at the
    /// same instant still jitter differently. A caller testing an exact retry delay passes a
    /// fixed one.
    pub(crate) fn with_seed(
        url: Url,
        config: TsConfig,
        now: Instant,
        seed: u64,
        hold_limits: HoldLimits,
    ) -> Result<Self, crate::Error> {
        let max_retry_after = config.max_retry_after;
        let max_refused_reason_bytes = config.max_refused_reason_bytes;
        Ok(Self {
            ts: TsHttpClient::with_seed(url.as_str(), config, now, seed)
                .map_err(|e| crate::Error::InvalidConfig(crate::error::ConfigField::TsHttp(e)))?,
            url,
            events: VecDeque::new(),
            tracks: BTreeMap::new(),
            tracks_dirty: false,
            conn_connected: false,
            conn_seen_first_sample: false,
            connection_count: 0,
            stalled: false,
            failure_announced: false,
            caller_actions: VecDeque::new(),
            pcrs: PcrsOfRead::default(),
            now,
            declared: Some(DeclaredStreams::new(
                hold_limits.si_gate_capacity,
                hold_limits.profile,
            )),
            expected: BTreeMap::new(),
            resolved: BTreeSet::new(),
            hold: None,
            held: VecDeque::new(),
            hold_limits,
            max_retry_after,
            max_refused_reason_bytes,
            refused: None,
        })
    }

    pub(crate) fn url(&self) -> &Url {
        &self.url
    }

    #[cfg(test)]
    fn set_url(&mut self, url: Url) {
        self.url = url;
    }

    /// The PCRs (27 MHz) of the current read, in order, of the PID that carried the last one.
    pub fn pcrs(&self) -> &[u64] {
        &self.pcrs.ticks
    }

    #[cfg(test)]
    pub(crate) fn inject(&mut self, item: Option<Event>) {
        self.events.push_back(match item {
            Some(event) => Item::Event(event),
            None => Item::ClockJump,
        });
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        let ts = self.ts.next_deadline();
        let hold = self.hold.as_ref().and_then(|h| {
            let wall = self
                .hold_limits
                .wall_span()
                .and_then(|max| h.started.checked_add(max));
            if !self.active_resolved() {
                return wall;
            }
            match (wall, h.settle_from.checked_add(self.hold_limits.settle)) {
                (Some(wall), Some(settle)) => Some(wall.min(settle)),
                (one, other) => one.or(other),
            }
        });
        match (ts, hold) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Let the held tracks go if their hold has ended by `now`.
    pub(crate) fn settle(&mut self, now: Instant) {
        self.now = now;
        self.drain_ts_events();
    }

    /// Advance timers.
    pub fn on_deadline(&mut self, now: Instant) {
        self.now = now;
        self.ts.on_deadline(now);
        self.drain_ts_events();
    }

    /// Poll next tshttp action.
    pub fn poll_action(&mut self) -> Option<crate::tshttp::Action> {
        if let Some(action) = self.caller_actions.pop_front() {
            return Some(action);
        }
        let action = self.ts.poll()?;
        if matches!(action, crate::tshttp::Action::Reconnect { .. }) {
            self.drain_ts_events();
            if self.failure_announced {
                self.failure_announced = false;
            } else {
                self.push(Event::Status(Status::Reconnecting { attempt: 0 }));
            }
        }
        Some(action)
    }

    pub(crate) fn poll_item(&mut self) -> Option<Item> {
        self.drain_ts_events();
        self.events.pop_front()
    }

    fn push(&mut self, e: Event) {
        self.push_item(Item::Event(e));
    }

    fn push_item(&mut self, item: Item) {
        if self.hold.is_some() {
            self.held.push_back(item);
        } else {
            self.events.push_back(item);
        }
    }

    /// The kinds of audio/video stream the PMT declares that have not resolved to a track yet.
    pub(crate) fn unresolved_kinds(&self) -> BTreeSet<StreamKind> {
        self.expected
            .iter()
            .filter(|(pid, _)| !self.resolved.contains(*pid))
            .map(|(_, kind)| *kind)
            .collect()
    }

    /// Whether delivered samples wait here until the tracks of the connection are known.
    pub(crate) fn holds_samples(&self) -> bool {
        self.hold.is_some()
    }

    fn active_resolved(&self) -> bool {
        self.declared
            .as_ref()
            .is_some_and(|d| d.active_resolved(&self.resolved))
    }

    fn note_resolved(&mut self, pid: Option<Pid>) {
        let Some(pid) = pid else {
            return;
        };
        if self.resolved.insert(pid)
            && let Some(h) = self.hold.as_mut()
        {
            h.quiet_bytes = 0;
            h.settle_from = self.now;
            h.settle_base_span_us = h.span_us;
        }
    }

    fn release_hold(&mut self) {
        if self.hold.take().is_none() {
            return;
        }
        self.declared = None;
        if self.tracks_dirty {
            let vals: Vec<TrackSpec> = self.tracks.values().cloned().collect();
            self.events.push_back(Item::Event(Event::Tracks(vals)));
            self.tracks_dirty = false;
        }
        self.events.append(&mut self.held);
    }

    fn start_hold_if_unresolved(&mut self) {
        if self.hold.is_some() || self.conn_seen_first_sample || self.hold_limits.disabled() {
            return;
        }
        if self
            .declared
            .as_ref()
            .is_some_and(|d| !d.all_resolved(&self.resolved))
        {
            self.hold = Some(HoldState {
                started: self.now,
                bytes: 0,
                quiet_bytes: 0,
                first_pts: BTreeMap::new(),
                span_us: 0,
                settle_from: self.now,
                settle_base_span_us: 0,
            });
        }
    }

    fn release_hold_if_due(&mut self) {
        let Some(h) = self.hold.as_ref() else {
            return;
        };
        let settled = self
            .now
            .saturating_duration_since(h.settle_from)
            .as_micros()
            >= self.hold_limits.settle.as_micros()
            || u128::from(h.span_us.saturating_sub(h.settle_base_span_us))
                >= self.hold_limits.settle.as_micros();
        let due = self.hold_limits.reached(
            h.bytes,
            h.quiet_bytes,
            h.span_us,
            self.now.saturating_duration_since(h.started),
        ) || self
            .declared
            .as_ref()
            .is_none_or(|d| d.all_resolved(&self.resolved))
            || (settled && self.active_resolved());
        if due {
            self.release_hold();
        }
    }

    fn note_held_sample(&mut self, track: TrackId, pts: Option<i64>) {
        let (Some(pts), Some(spec)) = (pts, self.tracks.get(&track)) else {
            return;
        };
        let timescale = i128::from(spec.timescale.get());
        let Some(h) = self.hold.as_mut() else {
            return;
        };
        let first = *h.first_pts.entry(track).or_insert(pts);
        let span = i128::from(pts.saturating_sub(first)) * (MICROS_PER_SEC as i128) / timescale;
        h.span_us = h
            .span_us
            .max(u64::try_from(span.max(0)).unwrap_or(u64::MAX));
    }

    /// Response callback.
    pub fn on_response(&mut self, status: StatusCode, headers: &HeaderMap, now: Instant) {
        self.now = now;
        let retry_after = retry_after(status, headers, now, None, self.max_retry_after);
        self.refused = (status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::SERVICE_UNAVAILABLE)
            .then(|| {
                RefusedCapture::new(status, retry_after, headers, self.max_refused_reason_bytes)
            });
        self.ts.set_retry_after(retry_after.unwrap_or_default());
        self.ts.on_response(status, headers, now);
        self.drain_ts_events();
    }

    /// Hold or release the stall timers because the host stopped or resumed
    /// reading this connection.
    pub fn set_read_paused(&mut self, paused: bool, now: Instant) {
        self.now = now;
        self.ts.set_read_paused(paused, now);
    }

    /// Body bytes of a refused response; `true` once enough was captured to drop the connection.
    pub fn on_refused_body(&mut self, bytes: &[u8], now: Instant) -> bool {
        self.now = now;
        self.refused.as_mut().is_some_and(|r| r.push(bytes))
    }

    /// Whether the refused response's body can still become the reason.
    pub fn refused_wants_body(&self) -> bool {
        self.refused
            .as_ref()
            .is_some_and(RefusedCapture::wants_body)
    }

    /// Emit the pending [`Event::ServerRefused`] with the body captured so far.
    pub fn flush_refused(&mut self) {
        if let Some(r) = self.refused.take() {
            self.push(r.into_event());
        }
    }

    /// Data callback.
    pub fn on_data(&mut self, bytes: &[u8], now: Instant) {
        self.now = now;
        self.pcrs.clear();
        if let Some(d) = self.declared.as_mut() {
            d.feed(bytes);
            if d.kinds() != &self.expected {
                self.expected.clone_from(d.kinds());
            }
        }
        if let Some(h) = self.hold.as_mut() {
            h.bytes = h.bytes.saturating_add(bytes.len());
            h.quiet_bytes = h.quiet_bytes.saturating_add(bytes.len());
        }
        if self.stalled && !bytes.is_empty() {
            self.push(Event::Status(Status::Live));
            self.stalled = false;
        }
        self.ts.feed(bytes, now);
        self.drain_ts_events();
    }

    /// `len` bytes of media arrived for a source this adapter does not demux; `sampled` when they
    /// completed a sample. Status and timers follow as they do for [`Self::on_data`].
    pub(crate) fn on_media(&mut self, len: usize, sampled: bool, now: Instant) {
        self.now = now;
        let is_first_sample = sampled && !self.conn_seen_first_sample;
        self.conn_seen_first_sample |= sampled;
        if core::mem::take(&mut self.stalled) || is_first_sample {
            self.push(Event::Status(Status::Live));
        }
        self.ts.note_media(len, now, sampled);
        self.drain_ts_events();
    }

    /// Whether the connection is about to be given up for having produced no sample.
    pub(crate) fn start_due(&self, now: Instant) -> bool {
        self.ts.start_due(now)
    }

    /// Closed callback at transport level. The set of errors is the session's;
    /// this source only needs to know whether the connection ended cleanly.
    pub fn on_closed(&mut self, error: Option<&TransportError>, now: Instant) {
        self.now = now;
        if error.is_some() {
            self.ts.on_failure(now);
        } else {
            self.ts.on_eof(now);
        }
        self.drain_ts_events();
    }

    /// Error callback.
    pub fn on_failure(&mut self, now: Instant) {
        self.now = now;
        self.ts.on_failure(now);
        self.drain_ts_events();
    }

    /// Reconnect at `now`.
    pub fn reconnect(&mut self, now: Instant) {
        self.now = now;
        self.ts.reconnect(now);
        while let Some(action) = self.ts.poll() {
            self.caller_actions.push_back(action);
        }
        self.drain_ts_events();
    }

    fn drain_ts_events(&mut self) {
        while let Some(ev) = self.ts.next_event() {
            self.map_ts_event(ev);
        }
        self.release_hold_if_due();
    }

    fn map_ts_event(&mut self, e: crate::tshttp::Event) {
        match e {
            crate::tshttp::Event::Finite { expected_bytes } => {
                self.release_hold();
                self.push(Event::Finite { expected_bytes });
            }
            crate::tshttp::Event::Ended => {
                self.release_hold();
                self.push(Event::Status(Status::Ended));
            }
            crate::tshttp::Event::Connected => {
                self.refused = None;
                self.release_hold();
                self.declared = Some(DeclaredStreams::new(
                    self.hold_limits.si_gate_capacity,
                    self.hold_limits.profile,
                ));
                self.expected.clear();
                self.resolved.clear();
                self.tracks.clear();
                self.tracks_dirty = true;
                self.connection_count = self.connection_count.saturating_add(1);
                if self.connection_count > 1 {
                    self.push(Event::Discontinuity);
                }
                self.push(Event::Status(Status::Establishing));
                self.conn_connected = true;
                self.conn_seen_first_sample = false;
            }
            crate::tshttp::Event::Demux(ev) => match *ev {
                DemuxEvent::ClockReference {
                    ticks,
                    clock_hz,
                    provenance,
                    ..
                } => {
                    self.pcrs.push(provenance.pid, to_27mhz(ticks, clock_hz));
                }
                DemuxEvent::Discontinuity { kind, track, .. } => {
                    if matches!(kind, DiscontinuityKind::Signalled) {
                        self.push_item(Item::ClockJump);
                    } else if let Some(track) = track {
                        self.push_item(Item::Rejoin(track));
                    }
                }
                DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                    self.note_resolved(spec.source_pid);
                    self.tracks.insert(spec.track_id, spec);
                    self.tracks_dirty = true;
                }
                DemuxEvent::TrackAbandoned { provenance, .. } => {
                    self.note_resolved(provenance.pid);
                }
                DemuxEvent::TrackRemoved { track_id, .. } => {
                    self.tracks.remove(&track_id);
                    self.tracks_dirty = true;
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => {
                    let pts = sample.timing.and_then(|t| t.pts());
                    if !self.conn_seen_first_sample {
                        self.start_hold_if_unresolved();
                        self.conn_seen_first_sample = true;
                        if self.hold.is_none() {
                            self.declared = None;
                            if self.tracks_dirty {
                                let vals: Vec<TrackSpec> = self.tracks.values().cloned().collect();
                                self.push(Event::Tracks(vals));
                                self.tracks_dirty = false;
                            }
                        }
                        if self.conn_connected {
                            self.push(Event::Status(Status::Live));
                        }
                    } else if self.tracks_dirty && self.hold.is_none() {
                        let vals: Vec<TrackSpec> = self.tracks.values().cloned().collect();
                        self.push(Event::Tracks(vals));
                        self.tracks_dirty = false;
                    }
                    self.push(Event::Sample {
                        track: track_id,
                        sample,
                        join: None,
                    });
                    self.note_held_sample(track_id, pts);
                }
                DemuxEvent::DisplayChanged {
                    track_id,
                    display,
                    pts,
                    ..
                } => {
                    self.start_hold_if_unresolved();
                    if self.tracks_dirty && self.hold.is_none() {
                        let vals: Vec<TrackSpec> = self.tracks.values().cloned().collect();
                        self.push(Event::Tracks(vals));
                        self.tracks_dirty = false;
                    }
                    self.push(Event::DisplayChanged {
                        track: track_id,
                        pts,
                        display,
                    });
                }
                _ => {}
            },
            crate::tshttp::Event::Damage(damage) => {
                self.push(Event::Damage(damage));
            }
            crate::tshttp::Event::StallNotice { stalled } => {
                self.release_hold();
                self.push(Event::Status(Status::Stalled { stalled }));
                self.stalled = true;
            }
            crate::tshttp::Event::ConnectionLost { cause } => {
                self.push(Event::ConnectionLost { cause });
            }
            crate::tshttp::Event::Reconnecting { attempt } => {
                self.release_hold();
                self.failure_announced = true;
                self.push(Event::Status(Status::Reconnecting { attempt }));
            }
            crate::tshttp::Event::NotFound => {
                self.release_hold();
                self.push(Event::Status(Status::NotFound));
            }
            crate::tshttp::Event::Starved(k) => {
                self.release_hold();
                self.push(Event::Starved(k));
            }
            crate::tshttp::Event::DemuxError(error) => {
                self.release_hold();
                self.push(Event::Status(Status::DemuxError {
                    reason: error.to_string(),
                }));
            }
            crate::tshttp::Event::GaveUp { attempts } => {
                self.release_hold();
                self.push(Event::Error {
                    kind: crate::ErrorKind::ReconnectAttemptsExhausted { attempts },
                    fatal: true,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_keeps_the_pcrs_of_the_pid_seen_last() {
        let pid = |n: u16| Some(Pid::try_new(n).expect("a PID"));
        let mut p = PcrsOfRead::default();
        for (from, ticks) in [(1, 10), (1, 20), (2, 900), (2, 910)] {
            p.push(pid(from), ticks);
        }
        assert_eq!(p.ticks, [900, 910]);
        p.clear();
        p.push(pid(2), 920);
        assert_eq!(p.ticks, [920]);
    }

    #[test]
    fn set_url_replaces_the_request_url() {
        let first = Url::parse("http://example.invalid/a.ts").unwrap();
        let second = Url::parse("http://example.invalid/b.ts").unwrap();
        let mut source = TsHttpSource::new(
            first.clone(),
            crate::test_support::ts_http_config(),
            Instant::ZERO,
            HoldLimits::from_config(&crate::test_support::config()),
        );
        assert_eq!(source.url(), &first);
        source.set_url(second.clone());
        assert_eq!(source.url(), &second);
    }
}
