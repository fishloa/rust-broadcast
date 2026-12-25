//! One connection of the server: what was received and not answered yet, and whose media goes over it.

use core::net::SocketAddr;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use broadcast_core::stage::Instant;

use super::config::{Rtsp2ServerLimits, Rtsp2ServerTimings};
use super::event::{ConnectionEnd, Requester, ServerRequestId, SessionHandle, StreamHandle};
use super::inlet::{Head, Inlet, Received};
use super::reply::Reply;
use super::request::ServerMethod;
use super::session::pipeline_number;
use crate::Method;
use crate::lex::scan;
use crate::start_version::Family;
use crate::v2::{
    AcceptRanges, CSeq, Conditions, Connection as ConnectionHeader, HeaderLimits, HeaderName,
    InterleavedChannels, ParameterName, ProxySupported, RangeFormat, Reading, Security, Timestamp,
    TransportSpec,
};
use url::Url;

/// What a response repeats from its request.
#[derive(Default)]
pub(super) struct Echo {
    pub(super) cseq: Option<CSeq>,
    /// Whether the request was in RTSP 1.0, which must not be answered in 2.0 (App. H).
    pub(super) is_version_1: bool,
    pub(super) timestamp: Option<String>,
    /// `Proxy-Supported`.
    pub(super) proxies: Option<String>,
    /// `Pipelined-Requests`.
    pub(super) pipeline: Option<String>,
    pub(super) wants_supported: bool,
    pub(super) wants_close: bool,
}

fn joined(head: &Head, header: HeaderName) -> Option<Vec<u8>> {
    header.join_lines(head.values(header.name())).ok()
}

impl Echo {
    pub(super) fn of(head: &Head, version: Option<Family>, limits: &HeaderLimits) -> Self {
        let cseq = joined(head, HeaderName::CSeq)
            .and_then(|value| CSeq::parse(value, limits, Reading::Strict).ok());
        let closes = joined(head, HeaderName::Connection)
            .and_then(|value| ConnectionHeader::parse(value, limits, Reading::Strict).ok());
        // §18.53 and §18.38 want them back as they were, as far as they are what they should be. A
        // `Pipelined-Requests` beside a `Session` is as good as not there (§18.33).
        let written = |header: HeaderName| {
            let value = String::from_utf8(joined(head, header)?).ok()?;
            scan::unfold(&value).map(Cow::into_owned)
        };
        let timestamp = written(HeaderName::Timestamp)
            .filter(|value| Timestamp::parse(value, limits, Reading::Strict).is_ok());
        let proxies = written(HeaderName::ProxySupported)
            .filter(|value| ProxySupported::parse(value, limits, Reading::Strict).is_ok());
        let has_session = head.values(HeaderName::Session.name()).next().is_some();
        let pipeline = written(HeaderName::PipelinedRequests)
            .filter(|value| !has_session && pipeline_number(value).is_some());
        Self {
            cseq: cseq.map(|cseq| *cseq.value()),
            is_version_1: version == Some(Family::Rtsp1),
            timestamp,
            proxies,
            pipeline,
            wants_supported: head.values(HeaderName::Supported.name()).next().is_some(),
            wants_close: closes.is_some_and(|closes| closes.value().closes()),
        }
    }
}

impl Echo {
    /// What a 100 (Continue) repeats of the request.
    pub(super) fn for_interim(&self) -> Self {
        Self {
            cseq: self.cseq,
            timestamp: self.timestamp.clone(),
            ..Self::default()
        }
    }
}

/// A question the host has.
pub(super) enum Ask {
    Options {
        session: Option<SessionHandle>,
    },
    Describe(Conditions),
    Setup(Box<SetupAsk>),
    Play {
        session: SessionHandle,
        uri: Url,
        /// That of the `Range` in the request.
        format: Option<RangeFormat>,
        wants_scale: bool,
        wants_speed: bool,
    },
    /// Where the session stands, to go with a refusal.
    Position {
        session: SessionHandle,
        /// That of the `Range` in the request, if the media has it.
        format: Option<RangeFormat>,
        refusal: Reply,
    },
    Pause {
        session: SessionHandle,
    },
    Parameters {
        session: Option<SessionHandle>,
        uri: Url,
        queries: Vec<HeaderName>,
        format: Option<RangeFormat>,
        names: Vec<ParameterName>,
        conditions: Conditions,
    },
    SetParameters {
        session: Option<SessionHandle>,
        names: Vec<ParameterName>,
    },
}

pub(super) struct SetupAsk {
    pub(super) session: SessionHandle,
    pub(super) is_new_session: bool,
    pub(super) stream: StreamHandle,
    pub(super) is_new_stream: bool,
    pub(super) uri: Url,
    pub(super) offers: Vec<TransportSpec>,
    pub(super) accept_ranges: AcceptRanges,
    /// The `Pipelined-Requests` to bind to a new session.
    pub(super) pipeline: Option<u64>,
    pub(super) requester: Requester,
    pub(super) conditions: Conditions,
}

impl Ask {
    /// The session that waits for the answer.
    pub(super) fn session(&self) -> Option<SessionHandle> {
        match self {
            Self::Options { session }
            | Self::Parameters { session, .. }
            | Self::SetParameters { session, .. } => *session,
            Self::Describe(_) => None,
            Self::Setup(ask) => (!ask.is_new_session).then_some(ask.session),
            Self::Play { session, .. }
            | Self::Position { session, .. }
            | Self::Pause { session } => Some(*session),
        }
    }

    /// Whether a success makes a new session.
    pub(super) const fn makes_session(&self) -> bool {
        matches!(self, Self::Setup(ask) if ask.is_new_session)
    }

    pub(super) const fn method(&self) -> Method {
        match self {
            Self::Options { .. } => Method::Options,
            Self::Describe(_) => Method::Describe,
            Self::Setup(_) => Method::Setup,
            Self::Play { .. } | Self::Position { .. } => Method::Play,
            Self::Pause { .. } => Method::Pause,
            Self::Parameters { .. } => Method::GetParameter,
            Self::SetParameters { .. } => Method::SetParameter,
        }
    }

    /// The parameters that the request names.
    pub(super) fn parameters(&self) -> &[ParameterName] {
        match self {
            Self::Parameters { names, .. } | Self::SetParameters { names, .. } => names,
            _ => &[],
        }
    }
}

pub(super) enum Work {
    Request(Box<Received>, Requester),
    /// Refused for what its head says. The method if it could be read.
    Refused(Option<Method>, Box<Reply>),
    AtHost(Ask),
}

/// The bindings of `Pipelined-Requests` (§18.33) by the user and the number: two users behind one
/// proxy do not meet in one.
pub(super) type Pipelines = BTreeMap<(Option<String>, u64), SessionHandle>;

/// A request without its final answer.
pub(super) struct Waiting {
    pub(super) number: u64,
    pub(super) echo: Echo,
    pub(super) work: Work,
    /// Why the connection ends with the answer.
    pub(super) closes: Option<ConnectionEnd>,
    pub(super) continue_due: Option<Instant>,
    pub(super) size: usize,
}

impl Waiting {
    pub(super) const fn is_at_host(&self) -> bool {
        matches!(self.work, Work::AtHost(_))
    }
}

/// What the outcome of a request of the server changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Consequence {
    None,
    /// The session ends once the client has said yes, or nothing (§13.10).
    EndSession(SessionHandle),
    /// Likewise the connection, with every session on it.
    EndConnection,
    /// The connection ends whatever the client says: its sessions are over.
    Close,
}

/// A request of the server without its answer.
pub(super) struct Unanswered {
    pub(super) request: ServerRequestId,
    pub(super) method: ServerMethod,
    pub(super) session: Option<SessionHandle>,
    pub(super) consequence: Consequence,
    /// Its place among the writes of the connection.
    pub(super) write: u64,
    /// From when its time counts. `None` while the host has not taken it.
    pub(super) waits_since: Option<Instant>,
    /// When the host asked for it.
    pub(super) sent_at: Instant,
}

impl Unanswered {
    /// When it has waited too long. While the host has not taken it, and while it was asked to stop reading an answer cannot come, so
    /// only the limit counts, which a client cannot move.
    pub(super) fn due(&self, timings: &Rtsp2ServerTimings, is_stopped: bool) -> Option<Instant> {
        let limit = self.sent_at.checked_add(timings.response_limit);
        let since = self.waits_since;
        since
            .and_then(|since| since.checked_add(timings.response_timeout))
            .filter(|_| !is_stopped)
            .into_iter()
            .chain(limit)
            .min()
    }
}

pub(super) struct Connection {
    pub(super) peer: SocketAddr,
    pub(super) security: Security,
    pub(super) inlet: Inlet,
    pub(super) queue: VecDeque<Waiting>,
    queued_bytes: usize,
    pub(super) pipelines: Pipelines,
    /// The sessions that are controlled from here.
    pub(super) sessions: BTreeSet<SessionHandle>,
    /// The sessions that were made here, wherever they are controlled from now.
    pub(super) made: BTreeSet<SessionHandle>,
    pub(super) channels: BTreeMap<u8, StreamHandle>,
    /// Since when the host is asked not to read.
    pub(super) stopped_at: Option<Instant>,
    /// Every whole message that was received is in the queue.
    pub(super) is_drained: bool,
    /// Nothing more is read: the last request is in the queue.
    pub(super) is_doomed: bool,
    /// The session the first request waits for, and its place in the line.
    pub(super) blocked_on: Option<(SessionHandle, u64)>,
    /// The session whose turn the first request has.
    pub(super) turn: Option<SessionHandle>,
    /// The writes so far, those of them the host has taken, and which of them was the last 100.
    written: u64,
    taken: u64,
    last_interim: u64,
    /// When the client was heard last, or could speak again.
    pub(super) heard_at: Instant,
    /// When the last request that was let in began to be handled, or the connection was accepted.
    /// Bytes alone and refused requests do not move it, so a connection without a session cannot
    /// keep its place by sending now and then.
    pub(super) active_at: Instant,
    /// When the first byte of the message now half received arrived.
    pub(super) message_began: Option<Instant>,
    pub(super) due: Option<Instant>,
    /// `None` when the numbers are used up.
    pub(super) next_cseq: Option<CSeq>,
    pub(super) unanswered: BTreeMap<CSeq, Unanswered>,
    /// The server has ended everything on it and waits for the answer to its TEARDOWN. Requests are not
    /// taken up any more.
    pub(super) is_leaving: bool,
    /// Sessions whose time came while there was input that was not looked at: a sign of life may be in
    /// it.
    pub(super) parked: BTreeSet<SessionHandle>,
}

impl Connection {
    pub(super) fn new(
        peer: SocketAddr,
        security: Security,
        limits: &Rtsp2ServerLimits,
        first_cseq: CSeq,
        now: Instant,
    ) -> Self {
        Self {
            peer,
            security,
            inlet: Inlet::new(&limits.engine.transport),
            queue: VecDeque::new(),
            queued_bytes: 0,
            pipelines: Pipelines::new(),
            sessions: BTreeSet::new(),
            made: BTreeSet::new(),
            channels: BTreeMap::new(),
            stopped_at: None,
            is_drained: true,
            is_doomed: false,
            blocked_on: None,
            turn: None,
            written: 0,
            taken: 0,
            last_interim: 0,
            heard_at: now,
            active_at: now,
            message_began: None,
            due: None,
            next_cseq: Some(first_cseq),
            unanswered: BTreeMap::new(),
            is_leaving: false,
            parked: BTreeSet::new(),
        }
    }

    /// Whether a request of the server can be sent here and its answer be read.
    pub(super) const fn is_reachable(&self) -> bool {
        !self.is_doomed && !self.is_leaving
    }

    pub(super) fn is_full(&self, limits: &Rtsp2ServerLimits) -> bool {
        self.queue.len() >= limits.max_queued_requests
            || self.queued_bytes >= limits.engine.transport.max_inbound_bytes
    }

    pub(super) const fn on_written(&mut self, is_interim: bool) {
        self.written = self.written.saturating_add(1);
        if is_interim {
            self.last_interim = self.written;
        }
    }

    /// The place of the next write.
    pub(super) const fn next_write(&self) -> u64 {
        self.written.saturating_add(1)
    }

    /// The host has taken the next write. Whether it was a request, whose time starts.
    pub(super) fn on_taken(&mut self, now: Instant) -> bool {
        self.taken = self.taken.saturating_add(1);
        let mut requests = self.unanswered.values_mut();
        let request = requests.find(|request| request.write == self.taken);
        request.is_some_and(|request| {
            request.waits_since = Some(now);
            true
        })
    }

    /// The write at `place`, which the host has not taken, is taken back. How many are before it.
    pub(super) fn on_withdrawn(&mut self, place: u64) -> usize {
        self.written = self.written.saturating_sub(1);
        self.last_interim -= u64::from(self.last_interim > place);
        for request in self.unanswered.values_mut() {
            request.write -= u64::from(request.write > place);
        }
        let before = place.saturating_sub(self.taken).saturating_sub(1);
        usize::try_from(before).unwrap_or(usize::MAX)
    }

    /// Whether the host has yet to take a 100. Media and answers do not count: while a stream plays
    /// there is always something to take, and the client still has to be told to wait.
    pub(super) const fn has_interim_to_take(&self) -> bool {
        self.last_interim > self.taken
    }

    /// The bytes of this connection the server holds.
    pub(super) fn held_bytes(&self) -> usize {
        self.queued_bytes.saturating_add(self.inlet.len())
    }

    /// How many sessions the connection answers for: those it made and those it took over.
    pub(super) fn session_count(&self) -> usize {
        self.made.union(&self.sessions).count()
    }

    pub(super) fn push(&mut self, waiting: Waiting) {
        self.queued_bytes = self.queued_bytes.saturating_add(waiting.size);
        self.is_doomed |= waiting.closes.is_some();
        self.queue.push_back(waiting);
    }

    pub(super) fn pop(&mut self) -> Option<Waiting> {
        let waiting = self.queue.pop_front()?;
        self.queued_bytes = self.queued_bytes.saturating_sub(waiting.size);
        Some(waiting)
    }

    pub(super) fn drop_queue(&mut self) -> VecDeque<Waiting> {
        self.queued_bytes = 0;
        core::mem::take(&mut self.queue)
    }

    /// Puts the first request back.
    pub(super) fn unpop(&mut self, waiting: Waiting) {
        self.queued_bytes = self.queued_bytes.saturating_add(waiting.size);
        self.queue.push_front(waiting);
    }

    /// The question the host has, if it is the one with `number`.
    pub(super) fn ask(&self, number: u64) -> Option<&Ask> {
        let waiting = self.queue.front().filter(|w| w.number == number)?;
        match &waiting.work {
            Work::AtHost(ask) => Some(ask),
            _ => None,
        }
    }

    fn holds_partial_message(&self) -> bool {
        self.is_drained && !self.is_doomed && self.inlet.is_in_a_message()
    }

    pub(super) fn message_due(&self, timings: &Rtsp2ServerTimings) -> Option<Instant> {
        let is_waited_for = self.holds_partial_message();
        is_waited_for.then(|| self.heard_at.checked_add(timings.message_timeout))?
    }

    pub(super) fn message_limit_due(&self, timings: &Rtsp2ServerTimings) -> Option<Instant> {
        let is_limited = self.holds_partial_message() && self.sessions.is_empty();
        let began = self.message_began.filter(|_| is_limited)?;
        began.checked_add(timings.message_limit)
    }

    pub(super) fn idle_due(&self, timings: &Rtsp2ServerTimings) -> Option<Instant> {
        let is_idle = self.sessions.is_empty()
            && self.queue.is_empty()
            && self.unanswered.is_empty()
            && !self.holds_partial_message();
        is_idle.then(|| self.active_at.checked_add(timings.linger))?
    }

    /// When the first request of the server has waited too long.
    pub(super) fn answer_due(&self, timings: &Rtsp2ServerTimings) -> Option<Instant> {
        let is_stopped = self.stopped_at.is_some();
        let waiting = self.unanswered.values();
        waiting
            .filter_map(|request| request.due(timings, is_stopped))
            .min()
    }

    /// The answers can come again, and the time when they could not does not count.
    pub(super) fn resume(&mut self, now: Instant) {
        let Some(stopped_at) = self.stopped_at.take() else {
            return;
        };
        for request in self.unanswered.values_mut() {
            request.waits_since = request.waits_since.map(|since| {
                let lost = now.saturating_duration_since(stopped_at.max(since));
                since.checked_add(lost).unwrap_or(now)
            });
        }
    }

    pub(super) fn next_due(&self, timings: &Rtsp2ServerTimings) -> Option<Instant> {
        let continues = self.queue.iter().filter_map(|waiting| waiting.continue_due);
        continues
            .chain(self.message_due(timings))
            .chain(self.message_limit_due(timings))
            .chain(self.idle_due(timings))
            .chain(self.answer_due(timings))
            .min()
    }

    /// Channels for `stream`: the ones the client named if they can be had, else the first ones that
    /// are free. RTCP gets the first free one above RTP (§14).
    pub(super) fn free_channels(
        &self,
        wanted: InterleavedChannels,
        stream: StreamHandle,
    ) -> Option<InterleavedChannels> {
        let is_free = |channel: &u8| {
            self.channels
                .get(channel)
                .is_none_or(|owner| *owner == stream)
        };
        let with_rtp = |rtp: u8| {
            if !is_free(&rtp) {
                return None;
            }
            if wanted.rtcp().is_none() {
                return Some(InterleavedChannels::single(rtp));
            }
            let rtcp = (rtp..=u8::MAX).skip(1).find(is_free)?;
            InterleavedChannels::new(rtp, rtcp).ok()
        };
        with_rtp(wanted.rtp()).or_else(|| (0..=u8::MAX).find_map(with_rtp))
    }
}
