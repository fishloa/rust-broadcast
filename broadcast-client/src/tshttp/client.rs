use alloc::collections::VecDeque;
use alloc::string::String;
use core::time::Duration;

use transmux::{DemuxEvent, StreamingTsDemux, TsDemuxLimits};

use crate::tshttp::config::Config;
use crate::tshttp::events::{Action, Event};
use crate::tshttp::policy::{Flush, TsHttpPolicy};
use broadcast_core::stage::Instant;
use http::{HeaderMap, StatusCode};

/// TS-over-HTTP pull session client (DESIGN.md): [`TsHttpPolicy`] plus a
/// [`StreamingTsDemux`] fed the body bytes.
pub struct TsHttpClient {
    policy: TsHttpPolicy,
    demux: StreamingTsDemux,
    opens: u64,
    /// The caller's PES unit ceiling, carried across a reconnect's fresh demux.
    ts_demux: TsDemuxLimits,
}

/// Drain `demux` into `events`; `true` when it produced at least one sample.
fn drain_demux(demux: &mut StreamingTsDemux, events: &mut VecDeque<Event>) -> bool {
    let mut sampled = false;
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::Damage(damage) => events.push_back(Event::Damage(damage)),
            other => {
                sampled |= matches!(other, DemuxEvent::Sample { .. });
                events.push_back(Event::Demux(Box::new(other)));
            }
        }
    }
    sampled
}

impl TsHttpClient {
    /// Create a client (T1), its retry jitter drawn from `seed` (see
    /// [`TsHttpPolicy::with_seed`]).
    ///
    /// # Errors
    ///
    /// The [`ConfigError`](super::config::ConfigError) [`Config::validate`] reports for an
    /// inconsistent `config`.
    pub(crate) fn with_seed(
        url: impl Into<String>,
        config: Config,
        now: Instant,
        seed: u64,
    ) -> Result<Self, super::config::ConfigError> {
        let ts_demux = config.ts_demux;
        let policy = TsHttpPolicy::with_seed(url, config, now, seed)?;
        let opens = policy.open_count();
        Ok(Self {
            policy,
            demux: StreamingTsDemux::new(ts_demux),
            opens,
            ts_demux,
        })
    }

    fn sync_demux(&mut self) {
        let opens = self.policy.open_count();
        if opens != self.opens {
            self.opens = opens;
            self.demux = StreamingTsDemux::new(self.ts_demux);
        }
    }

    fn flush_demux(&mut self, now: Instant) {
        let finished = self.demux.finish();
        let sampled = drain_demux(&mut self.demux, self.policy.events_mut());
        if sampled {
            self.policy.on_sample(now);
        }
        if let Err(error) = finished {
            self.policy.push_event(Event::DemuxError(error));
        }
    }

    /// Poll next action.
    pub fn poll(&mut self) -> Option<Action> {
        self.policy.poll()
    }

    /// Poll next event.
    pub fn next_event(&mut self) -> Option<Event> {
        self.policy.next_event()
    }

    /// Response headers received (T2-T4).
    pub fn on_response(&mut self, status: StatusCode, headers: &HeaderMap, now: Instant) {
        self.policy.on_response(status, headers, now);
    }

    /// Server-requested retry delay (from a `Retry-After` header), to be applied to the next failed
    /// response. Call before [`Self::on_response`].
    pub fn set_retry_after(&mut self, retry_after: Duration) {
        self.policy.set_retry_after(retry_after);
    }

    /// Hold or release the stall timers because the host stopped or resumed reading.
    pub fn set_read_paused(&mut self, paused: bool, now: Instant) {
        self.policy.set_read_paused(paused, now);
    }

    /// Feed body bytes (T5, T14).
    pub fn feed(&mut self, chunk: &[u8], now: Instant) {
        if chunk.is_empty() || !self.policy.accepts_bytes() {
            return;
        }
        let fed = self.demux.feed(chunk);
        let sampled = drain_demux(&mut self.demux, self.policy.events_mut());
        if let Err(error) = fed {
            self.policy.push_event(Event::DemuxError(error));
        }
        self.policy.on_bytes(chunk.len(), now, sampled);
    }

    /// `len` bytes of media arrived that this client's demuxer does not read (T5, T14);
    /// `sampled` when they completed a sample.
    pub(crate) fn note_media(&mut self, len: usize, now: Instant, sampled: bool) {
        if sampled {
            self.policy.on_sample(now);
        }
        self.policy.on_bytes(len, now, sampled);
    }

    /// Whether the connection is about to be given up for having produced no sample.
    pub(crate) fn start_due(&self, now: Instant) -> bool {
        self.policy.start_due(now)
    }

    /// Body ended (T7, T8).
    pub fn on_eof(&mut self, now: Instant) {
        if self.policy.is_ended() {
            return;
        }
        self.flush_demux(now);
        self.policy.on_eof(now);
        self.sync_demux();
    }

    /// Connect/read failure (T4, T7, T8).
    pub fn on_failure(&mut self, now: Instant) {
        if self.policy.is_ended() {
            return;
        }
        self.flush_demux(now);
        self.policy.on_failure(now);
        self.sync_demux();
    }

    /// Caller-initiated reconnect (T13).
    pub fn reconnect(&mut self, now: Instant) {
        self.flush_demux(now);
        self.policy.reconnect(now);
        self.sync_demux();
    }

    /// Advance timers (T6, T10-T12, T15).
    pub fn on_deadline(&mut self, now: Instant) {
        let demux = &mut self.demux;
        let mut error = None;
        self.policy.on_deadline_with(now, |flush, events| {
            let flushed = match flush {
                Flush::Release => demux.restart_timeline(),
                Flush::Finish => demux.finish(),
            };
            if let Err(e) = flushed {
                error = Some(e);
            }
            drain_demux(demux, events)
        });
        if let (Some(error), false) = (error, self.policy.is_ended()) {
            self.policy.push_event(Event::DemuxError(error));
        }
        self.sync_demux();
    }

    /// Earliest deadline for [`Self::on_deadline`].
    pub fn next_deadline(&self) -> Option<Instant> {
        self.policy.next_deadline()
    }
}
