//! One connection of the client: its numbers, what was sent over it and not answered, and what of
//! the received bytes is not used yet.

use std::collections::BTreeMap;
use std::sync::Arc;

use broadcast_core::range::ByteRange;
use broadcast_core::stage::Instant;
use rtsp_types::headers::HeaderName as WireName;
use url::Url;

use super::config::ClientConfig;
use super::event::{ChannelOwner, ClientError, RequestId, SessionKey};
use super::session::Schedule;
use crate::Method;
use crate::framer::Versions;
use crate::inlet::{Inflow, Inlet};
use crate::v2::{CSeq, PipelineId, SessionToken, TransportOffer};

/// Whether the bytes of a connection are protected. Only the host can know.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Security {
    /// TLS with confidentiality (RFC 7826 §19.2).
    Tls,
    /// Anything else.
    Plain,
}

impl Security {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Tls => "TLS",
            Self::Plain => "plain",
        }
    }
}

broadcast_core::impl_spec_display!(Security);

/// On whose behalf a request was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Caller(RequestId),
    KeepAlive,
    /// The TEARDOWN of a session that was redirected or that nobody wants. Nothing depends on its answer.
    Cleanup,
}

/// A request that has no final answer. It holds what sending it again takes, never the
/// `Authorization` it was sent with.
#[derive(Debug)]
pub(super) struct Pending {
    pub(super) purpose: Purpose,
    pub(super) method: Method,
    pub(super) uri: Arc<Url>,
    pub(super) session: Option<SessionKey>,
    /// The identifier in its `Session` header.
    pub(super) named: Option<SessionToken>,
    pub(super) headers: Vec<(WireName, String)>,
    pub(super) body: Vec<u8>,
    pub(super) offer: Option<TransportOffer>,
    pub(super) auth_retries: u8,
    /// The streams of a redirected session that are still to be torn down after this one.
    pub(super) rest: Vec<Arc<Url>>,
    /// For that clean-up: the URI that takes the whole session, for a stream the server will not
    /// tear down alone.
    pub(super) aggregate: Option<Arc<Url>>,
    /// `None` when the clock cannot hold it.
    pub(super) answer_due: Option<Instant>,
}

impl Pending {
    /// A request the client makes by itself.
    pub(super) const fn own(
        purpose: Purpose,
        method: Method,
        uri: Arc<Url>,
        session: Option<SessionKey>,
    ) -> Self {
        Self {
            purpose,
            method,
            uri,
            session,
            named: None,
            headers: Vec::new(),
            body: Vec::new(),
            offer: None,
            auth_retries: 0,
            rest: Vec::new(),
            aggregate: None,
            answer_due: None,
        }
    }
}

/// The keep-alives of one session that were sent while the host did not read the connection, as one
/// record whatever their number: those from `first` to `last` that no request of the host or other
/// pending request accounts for.
#[derive(Debug)]
pub(super) struct Run {
    method: Method,
    uri: Arc<Url>,
    named: Option<SessionToken>,
    first: CSeq,
    last: CSeq,
    outstanding: usize,
    first_sent: Instant,
    last_sent: Instant,
    answer_due: Option<Instant>,
}

/// What an answer to one keep-alive of a [`Run`] stands for.
pub(super) struct RunAnswer {
    pub(super) pending: Pending,
    pub(super) sent_at: Instant,
    pub(super) run_ended: bool,
}

#[derive(Debug)]
pub(super) struct Connection {
    pub(super) security: Security,
    inlet: Inlet,
    junk: Option<ByteRange>,
    next_cseq: Option<CSeq>,
    next_pipeline: Option<PipelineId>,
    pub(super) pending: BTreeMap<CSeq, Pending>,
    silent: BTreeMap<SessionKey, Run>,
    pub(super) channels: BTreeMap<u8, ChannelOwner>,
    /// The server redirects the connection and every session on it, also one it names later.
    pub(super) redirect: Option<Schedule>,
    /// A redirection took effect: nothing new is expected here, and the client closes the connection
    /// once nothing uses it.
    pub(super) leaving: bool,
}

impl Connection {
    pub(super) fn new(security: Security, config: &ClientConfig) -> Self {
        Self {
            security,
            inlet: Inlet::new(&config.limits.transport).with_versions(Versions::Known),
            junk: None,
            next_cseq: Some(config.first_cseq),
            next_pipeline: Some(config.first_pipeline),
            pending: BTreeMap::new(),
            silent: BTreeMap::new(),
            channels: BTreeMap::new(),
            redirect: None,
            leaving: false,
        }
    }

    pub(super) fn peek_cseq(&self) -> Result<CSeq, ClientError> {
        self.next_cseq.ok_or(ClientError::NumbersUsedUp("CSeq"))
    }

    pub(super) fn sent(&mut self, cseq: CSeq, pending: Pending) {
        self.next_cseq = cseq.next();
        self.pending.insert(cseq, pending);
    }

    /// Whether the keep-alive of `session` can join a run: there is no run of another session whose
    /// numbers it would be among.
    pub(super) fn can_run(&self, session: SessionKey) -> bool {
        self.silent.keys().all(|key| *key == session)
    }

    pub(super) fn sent_silent(
        &mut self,
        session: SessionKey,
        cseq: CSeq,
        pending: &Pending,
        now: Instant,
    ) {
        self.next_cseq = cseq.next();
        match self.silent.get_mut(&session) {
            Some(run) => {
                run.last = cseq;
                run.last_sent = now;
                run.outstanding = run.outstanding.saturating_add(1);
            }
            None => {
                let run = Run {
                    method: pending.method.clone(),
                    uri: Arc::clone(&pending.uri),
                    named: pending.named.clone(),
                    first: cseq,
                    last: cseq,
                    outstanding: 1,
                    first_sent: now,
                    last_sent: now,
                    answer_due: None,
                };
                self.silent.insert(session, run);
            }
        }
    }

    /// Whether `cseq` is one a [`Run`] still waits for.
    pub(super) fn in_run(&self, cseq: CSeq) -> bool {
        self.silent
            .values()
            .any(|run| run.outstanding > 0 && run.first <= cseq && cseq <= run.last)
    }

    /// Takes one keep-alive off the run it is in. The time it was sent is that of the last of the run
    /// for the last one, and otherwise of the first: never later than the truth.
    pub(super) fn answer_silent(&mut self, cseq: CSeq) -> Option<RunAnswer> {
        let session = *self.silent.iter().find_map(|(session, run)| {
            (run.outstanding > 0 && run.first <= cseq && cseq <= run.last).then_some(session)
        })?;
        let run = self.silent.get_mut(&session)?;
        run.outstanding -= 1;
        let sent_at = if cseq == run.last {
            run.last_sent
        } else {
            run.first_sent
        };
        let pending = Pending {
            named: run.named.clone(),
            ..Pending::own(
                Purpose::KeepAlive,
                run.method.clone(),
                Arc::clone(&run.uri),
                Some(session),
            )
        };
        let run_ended = run.outstanding == 0;
        if run_ended {
            self.silent.remove(&session);
        }
        Some(RunAnswer {
            pending,
            sent_at,
            run_ended,
        })
    }

    /// Every request and keep-alive that waits has until `due` for its answer.
    pub(super) fn rearm(&mut self, due: Option<Instant>) {
        self.pending
            .values_mut()
            .for_each(|pending| pending.answer_due = due);
        self.silent
            .values_mut()
            .for_each(|run| run.answer_due = due);
    }

    pub(super) fn take_pipeline_id(&mut self) -> Result<PipelineId, ClientError> {
        let id = self
            .next_pipeline
            .ok_or(ClientError::NumbersUsedUp("Pipelined-Requests"))?;
        self.next_pipeline = id.next();
        Ok(id)
    }

    pub(super) fn push(&mut self, data: &[u8]) {
        self.inlet.push(data);
    }

    pub(super) fn check_backlog(&self) -> crate::Result<()> {
        self.inlet.check_backlog()
    }

    pub(super) fn holds_partial_message(&self) -> bool {
        !self.inlet.is_empty()
    }

    pub(super) fn take_junk(&mut self) -> Option<ByteRange> {
        self.junk.take()
    }

    /// The next message or frame. Junk before it is in [`take_junk`](Self::take_junk), one range
    /// however many reads it came in.
    pub(super) fn next(&mut self) -> crate::Result<Option<Inflow>> {
        loop {
            match self.inlet.next()? {
                Some(Inflow::Junk(more)) => {
                    self.junk = Some(match self.junk {
                        Some(run) => {
                            ByteRange::new(run.offset(), run.len().saturating_add(more.len()))
                        }
                        None => more,
                    });
                }
                other => return Ok(other),
            }
        }
    }

    pub(super) fn answer_due(&self) -> Option<Instant> {
        let runs = self.silent.values().filter_map(|run| run.answer_due);
        self.pending
            .values()
            .filter_map(|pending| pending.answer_due)
            .chain(runs)
            .min()
    }

    /// Frees the channels of a session, or of one stream of it.
    pub(super) fn forget_channels(&mut self, session: SessionKey, uri: Option<&Url>) {
        self.channels.retain(|_, owner| {
            owner.session != session || uri.is_some_and(|uri| *uri != *owner.uri)
        });
    }
}
