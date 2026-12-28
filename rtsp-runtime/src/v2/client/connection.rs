//! One connection of the client: its numbers, what was sent over it and not answered, and what of
//! the received bytes is not used yet.

use core::time::Duration;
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
    /// A keep-alive of a run, answered after another of the run that has already been answered by a
    /// replay or a replacement: it is not replayed or replaced again.
    pub(super) silent_repeat: bool,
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
            silent_repeat: false,
        }
    }
}

/// What one session has sent as keep-alives while the host did not read the connection that is not
/// answered yet, as one record whatever their number. Which numbers they have is in
/// `Connection::waiting`.
#[derive(Debug)]
pub(super) struct Run {
    method: Method,
    uri: Arc<Url>,
    named: Option<SessionToken>,
    last: CSeq,
    outstanding: usize,
    first_sent: Instant,
    last_sent: Instant,
    answer_due: Option<Instant>,
    reacted: bool,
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
    /// The numbers of the keep-alives of the runs that are not answered, as ranges: the first number
    /// of a range is its key. Ranges of one session that follow each other are one.
    waiting: BTreeMap<CSeq, (CSeq, SessionKey)>,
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
            waiting: BTreeMap::new(),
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

    pub(super) fn sent_silent(
        &mut self,
        session: SessionKey,
        cseq: CSeq,
        pending: &Pending,
        now: Instant,
    ) {
        self.next_cseq = cseq.next();
        let joins = self
            .waiting
            .last_entry()
            .filter(|tail| tail.get().1 == session && tail.get().0.next() == Some(cseq));
        match joins {
            Some(mut tail) => tail.get_mut().0 = cseq,
            None => {
                self.waiting.insert(cseq, (cseq, session));
            }
        }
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
                    last: cseq,
                    outstanding: 1,
                    first_sent: now,
                    last_sent: now,
                    answer_due: None,
                    reacted: false,
                };
                self.silent.insert(session, run);
            }
        }
    }

    fn waiting_for(&self, cseq: CSeq) -> Option<(CSeq, CSeq, SessionKey)> {
        let (first, (last, session)) = self.waiting.range(..=cseq).next_back()?;
        (cseq <= *last).then_some((*first, *last, *session))
    }

    /// Whether `cseq` is one a [`Run`] still waits for.
    pub(super) fn in_run(&self, cseq: CSeq) -> bool {
        self.waiting_for(cseq).is_some()
    }

    /// Takes one keep-alive off the run it is in, so that a second answer to it finds none. The time it
    /// was sent is that of the last of the run for the last one, and otherwise of the first: never
    /// later than the truth. Of the answers that fail, only the first of a run may be answered with a
    /// request.
    pub(super) fn answer_silent(&mut self, cseq: CSeq, failed: bool) -> Option<RunAnswer> {
        let (first, last, session) = self.waiting_for(cseq)?;
        self.waiting.remove(&first);
        let before = cseq.get().checked_sub(1).and_then(|n| CSeq::new(n).ok());
        if let Some(before) = before.filter(|before| first <= *before) {
            self.waiting.insert(first, (before, session));
        }
        if let Some(after) = cseq.next().filter(|after| *after <= last) {
            self.waiting.insert(after, (last, session));
        }
        let run = self.silent.get_mut(&session)?;
        run.outstanding -= 1;
        let sent_at = if cseq == run.last {
            run.last_sent
        } else {
            run.first_sent
        };
        let repeat = failed && run.reacted;
        run.reacted |= failed;
        let pending = Pending {
            named: run.named.clone(),
            silent_repeat: repeat,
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

    /// Every request and keep-alive that waits has until `fresh` for its answer, or, when the host
    /// has read nothing since it last did, the time it had, which waited for `paused_for`.
    pub(super) fn rearm(&mut self, fresh: Option<Instant>, paused_for: Option<Duration>) {
        let moved = |due: Option<Instant>| match (due, paused_for) {
            (Some(due), Some(paused)) => due.checked_add(paused),
            _ => fresh,
        };
        for pending in self.pending.values_mut() {
            pending.answer_due = moved(pending.answer_due);
        }
        for run in self.silent.values_mut() {
            run.answer_due = moved(run.answer_due);
        }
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

    /// The request `cseq` was taken for sending at `now`: its answer is due one response time from
    /// then. A request of a host that does not read is kept as a range of numbers instead of
    /// pending; the time of the first and last of a run follows the same rule.
    pub(super) fn mark_sent(
        &mut self,
        cseq: CSeq,
        now: Instant,
        timeout: Duration,
    ) -> Option<Instant> {
        let due = now.checked_add(timeout);
        if let Some(pending) = self.pending.get_mut(&cseq) {
            pending.answer_due = due;
            return due;
        }
        let session = self
            .waiting
            .values()
            .find(|(last, _)| *last == cseq)
            .map(|(_, session)| *session)?;
        let run = self.silent.get_mut(&session)?;
        run.answer_due = due;
        if cseq == run.last {
            run.last_sent = now;
        } else {
            run.first_sent = now;
        }
        due
    }

    /// Frees the channels of a session, or of one stream of it.
    pub(super) fn forget_channels(&mut self, session: SessionKey, uri: Option<&Url>) {
        self.channels.retain(|_, owner| {
            owner.session != session || uri.is_some_and(|uri| *uri != *owner.uri)
        });
    }
}
