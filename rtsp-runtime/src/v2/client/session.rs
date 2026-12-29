//! What the client keeps of one session, across connections.

use core::time::Duration;
use std::collections::BTreeMap;
use std::sync::Arc;

use broadcast_core::stage::Instant;
use url::Url;

use super::event::RequestId;
use super::incoming::Location;
use super::ledger::Ledger;
use crate::client::KEEPALIVE_FRACTION_DEN;
use crate::v2::{CSeq, DEFAULT_SESSION_TIMEOUT, PipelineId, SessionState, SessionToken};

/// How requests are sent before the server has named the session.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Startup {
    /// All at once, held together by a `Pipelined-Requests` header (RFC 7826 §12).
    Pipelined,
    /// One SETUP, and everything else after its answer.
    Sequential,
}

impl Startup {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Pipelined => "pipelined",
            Self::Sequential => "sequential",
        }
    }
}

broadcast_core::impl_spec_display!(Startup);

/// A redirection that is still to take effect.
#[derive(Debug, Clone)]
pub(super) struct Schedule {
    pub(super) at: Instant,
    pub(super) location: Option<Location>,
}

#[derive(Debug)]
pub(super) struct Entry {
    pub(super) startup: Startup,
    pub(super) id: Option<SessionToken>,
    /// It was made over TLS, so what is about it goes over TLS (RFC 7826 §19.3.1).
    pub(super) needs_tls: bool,
    /// Fixed by the first SETUP answer (RFC 7826 §10.5), or by an earlier answer that names one.
    pub(super) timeout: Option<Duration>,
    /// Good for the current connection only.
    pub(super) pipeline: Option<PipelineId>,
    pub(super) ledger: Ledger,
    /// When the last request was sent that succeeded. Only those count (RFC 7826 §13.8, §13.9), from
    /// the time they were sent: an answer is no sign of life of the client.
    alive_at: Option<Instant>,
    /// When each unanswered request was sent. They count until they fail.
    in_flight: BTreeMap<CSeq, Instant>,
    /// When the last of the keep-alives was sent that the host could not read an answer to. They count
    /// until one of them fails, or all are answered.
    silent_at: Option<Instant>,
    /// When the client last tried to keep the session alive.
    tried_at: Option<Instant>,
    last_sent_at: Option<Instant>,
    /// The server asked to be left alone until then.
    pub(super) hold_until: Option<Instant>,
    /// The server has not seen the session on the current connection.
    pub(super) unannounced: bool,
    /// The aggregate control URI, from a PLAY or PAUSE that succeeded and named no stream.
    pub(super) aggregate: Option<Arc<Url>>,
    /// The last PLAY that succeeded, by the number a PLAY_NOTIFY calls it.
    pub(super) played: Option<(CSeq, RequestId)>,
    pub(super) redirect: Option<Schedule>,
}

impl Entry {
    pub(super) const fn new(startup: Startup) -> Self {
        Self {
            startup,
            id: None,
            needs_tls: false,
            timeout: None,
            pipeline: None,
            ledger: Ledger::new(),
            alive_at: None,
            in_flight: BTreeMap::new(),
            silent_at: None,
            tried_at: None,
            last_sent_at: None,
            hold_until: None,
            unannounced: false,
            aggregate: None,
            played: None,
            redirect: None,
        }
    }

    /// Whether the server has the session, and has it on the current connection.
    pub(super) const fn is_managed(&self) -> bool {
        self.id.is_some() && !self.unannounced
    }

    pub(super) fn timeout(&self) -> Duration {
        self.timeout.unwrap_or(DEFAULT_SESSION_TIMEOUT)
    }

    pub(super) fn sent(&mut self, cseq: CSeq, now: Instant) {
        self.in_flight.insert(cseq, now);
        self.last_sent_at = Some(now);
        self.unannounced = false;
    }

    pub(super) fn sent_silently(&mut self, now: Instant) {
        self.silent_at = Some(now);
        self.last_sent_at = Some(now);
        self.unannounced = false;
    }

    /// The answer to a keep-alive of a run, sent at about `sent_at` (`None` for one that was
    /// never taken to write).
    pub(super) fn answered_silent(
        &mut self,
        success: bool,
        sent_at: Option<Instant>,
        run_ended: bool,
    ) {
        if success {
            self.alive_at = self.alive_at.max(sent_at);
        }
        if !success || run_ended {
            self.silent_at = None;
        }
    }

    pub(super) fn answered(&mut self, cseq: CSeq, success: bool) {
        let sent_at = self.in_flight.remove(&cseq);
        if success {
            self.alive_at = self.alive_at.max(sent_at);
        }
    }

    /// To be called before anything can fail, so that a failure is not due again at once.
    pub(super) fn tries(&mut self, now: Instant) {
        self.tried_at = Some(now);
        self.unannounced = false;
    }

    /// When the next sign of life is due: half the timeout after the last one, and after one that
    /// failed, a quarter of the timeout later, which leaves a second try before the timeout. A hold
    /// the server asked for (RFC 7826 §10.7, §17.5.4) ends before the session would, with the same
    /// quarter left for the request to arrive: waiting past that loses the session.
    pub(super) fn keep_alive_due(&self) -> Option<Instant> {
        self.id.as_ref()?;
        if self.unannounced {
            return self.last_sent_at;
        }
        let interval = self.timeout() / KEEPALIVE_FRACTION_DEN;
        let margin = interval / KEEPALIVE_FRACTION_DEN;
        let in_flight = self.in_flight.values().copied().max();
        let alive_at = self.alive_at.max(in_flight).max(self.silent_at);
        let last = alive_at.or(self.last_sent_at)?;
        let due = match alive_at {
            Some(alive_at) => alive_at.checked_add(interval)?,
            None => last,
        };
        let again = match self.tried_at {
            Some(tried_at) => tried_at.checked_add(margin)?,
            None => due,
        };
        let expiry = last.checked_add(self.timeout() - margin)?;
        let hold = self.hold_until.map_or(due, |hold| hold.min(expiry));
        Some(due.max(again).max(hold))
    }

    /// The URI that stands for the session (RFC 7826 §13.1 has "the media or the aggregated control
    /// URI"): the aggregate if it is known, else the first stream that no TEARDOWN is taking away.
    pub(super) fn control_uri(&self) -> Option<Arc<Url>> {
        let stream = || self.ledger.projected().streams.into_iter().next();
        self.confirmed_aggregate().or_else(stream)
    }

    /// The aggregate control URI, unless a SETUP has since made a stream of what passed for it.
    pub(super) fn confirmed_aggregate(&self) -> Option<Arc<Url>> {
        let aggregate = self.aggregate.as_ref()?;
        let is_stream = self.ledger.possible_streams().contains(aggregate);
        (!is_stream).then(|| Arc::clone(aggregate))
    }

    /// Whether a SETUP sent now may arrive after the session has ended, and make another.
    pub(super) fn may_be_ending(&self) -> bool {
        self.ledger.awaits_teardown()
            && (self.id.is_none() || self.ledger.projected().state == SessionState::Init)
    }

    /// The connection ended. A session the server never named cannot be addressed any more.
    pub(super) fn disconnected(&mut self) {
        self.pipeline = None;
        self.in_flight.clear();
        self.silent_at = None;
        self.unannounced = true;
        if self.id.is_none() {
            *self = Self::new(self.startup);
        }
    }
}
