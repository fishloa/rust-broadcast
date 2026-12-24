//! What the client keeps of one session, across connections.

use core::time::Duration;
use std::sync::Arc;

use broadcast_core::stage::Instant;
use url::Url;

use super::ledger::Ledger;
use crate::client::KEEPALIVE_FRACTION_DEN;
use crate::v2::{DEFAULT_SESSION_TIMEOUT, PipelineId, SessionToken};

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

#[derive(Debug)]
pub(super) struct Entry {
    pub(super) startup: Startup,
    pub(super) id: Option<SessionToken>,
    /// Fixed by the first SETUP answer (RFC 7826 §10.5).
    pub(super) timeout: Option<Duration>,
    /// Good for the current connection only.
    pub(super) pipeline: Option<PipelineId>,
    pub(super) ledger: Ledger,
    /// When the last request of the session was sent. Answers do not count: only requests show the
    /// server that the client is alive (RFC 7826 §10.5).
    pub(super) refreshed_at: Option<Instant>,
    /// The server asked to be left alone until then.
    pub(super) hold_until: Option<Instant>,
    /// The server has not seen the session on the current connection.
    pub(super) unannounced: bool,
    /// Where the last PLAY or PAUSE went.
    pub(super) control: Option<Arc<Url>>,
}

impl Entry {
    pub(super) const fn new(startup: Startup) -> Self {
        Self {
            startup,
            id: None,
            timeout: None,
            pipeline: None,
            ledger: Ledger::new(),
            refreshed_at: None,
            hold_until: None,
            unannounced: false,
            control: None,
        }
    }

    pub(super) fn timeout(&self) -> Duration {
        self.timeout.unwrap_or(DEFAULT_SESSION_TIMEOUT)
    }

    /// When the next sign of life is due.
    pub(super) fn keep_alive_due(&self) -> Option<Instant> {
        self.id.as_ref()?;
        let refreshed_at = self.refreshed_at?;
        if self.unannounced {
            return Some(refreshed_at);
        }
        let due = refreshed_at.checked_add(self.timeout() / KEEPALIVE_FRACTION_DEN)?;
        Some(self.hold_until.map_or(due, |hold| due.max(hold)))
    }

    /// The URI that stands for the session: the aggregate if one was used, else a stream of it.
    pub(super) fn control_uri(&self) -> Option<Arc<Url>> {
        let stream = || self.ledger.projected().streams.into_iter().next();
        self.control.clone().or_else(stream)
    }

    /// The connection ended. A session the server never named cannot be addressed any more.
    pub(super) fn disconnected(&mut self) {
        self.pipeline = None;
        self.unannounced = true;
        if self.id.is_none() {
            *self = Self::new(self.startup);
        }
    }
}
