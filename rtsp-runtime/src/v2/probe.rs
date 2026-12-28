//! The version probe: which RTSP version does the server on this connection speak?
//!
//! RFC 7826 Appendix H: a client may probe with an OPTIONS request carrying RTSP/2.0; a reply of
//! RTSP/1.0, or status 505 (RTSP Version Not Supported), means the client has to fall back to
//! RTSP 1.0 requests (`private/specs-verified/rtp/rtsp2/`). The request names
//! the resource, not `*`, which would ask the next hop (§7.1).
//!
//! | The server answers | [`ProbeOutcome`] |
//! |---|---|
//! | `RTSP/2.x`, any status but 505 | [`ProbeOutcome::V2`]: the connection is already a [`Client`] |
//! | `RTSP/1.x`, any final status, or 505 in any version | [`ProbeOutcome::V1`]: go on with a 1.0 session on this connection |
//! | closes, resets, or says nothing until the caller's timeout | [`ProbeOutcome::NoAnswer`] |
//! | another major version, any status but 505 | [`ProbeOutcome::NoAnswer`]: no engine here speaks it |
//!
//! The minor number and leading zeros do not count (§4.1): `RTSP/2.13` and `RTSP/02.0` are 2.0. An
//! interim answer (100) decides nothing in either version; the final one is waited for.
//!
//! **Report the end of the connection.** A read of zero bytes is not silence: tell the probe with
//! [`Probe::on_closed`], as with a reset. mediamtx closes at once, and a host that hands the empty
//! read to [`Probe::on_data`] instead waits for the whole timeout and learns the wrong reason.
//!
//! A [`Probe`] implements [`broadcast_net::connection::Connection`]: its outcome is its one event,
//! [`Event::Outcome`], and [`Probe::next_event`] gives it. What the host polls is an act on the
//! connection (`Action<RequestBytes>`); the outcome comes before [`Action::Close`].
//!
//! Nothing is decided for the caller. A [`Probe`] never falls back by itself, and a connection that
//! got no answer is not tried again with 1.0: whether to reconnect with 1.0 is the caller's call. **A
//! party on the path can force [`ProbeOutcome::V1`] by answering in 1.0, or [`ProbeOutcome::NoAnswer`]
//! by dropping the request**, and RTSP 1.0 offers Basic over plain TCP. A caller that has credentials
//! it would not send in the clear, or that wants RTSP 2.0 or nothing, must treat both outcomes as a
//! refusal, and not as proof that the server cannot do better.
//!
//! The request carries no credentials. An answer counts for the probe only if its `CSeq` is the
//! probe's; an answer in 2.0 without one is noise. An answer in 1.0 and a 505 without a `CSeq` are
//! heard, since a server that cannot read the request cannot repeat its number.
//!
//! What follows the answer on the wire is not lost. For 2.0 it is read by the [`Client`] handed over;
//! for 1.0 it is [`ProbeOutcome::V1::leftover`]. The `CSeq` of the probe is 1.0's too:
//! [`ProbeOutcome::V1::next_cseq`] is the first number the 1.0 session may use.

use core::time::Duration;

use std::collections::VecDeque;

use broadcast_core::stage::Instant;
use rtsp_types::headers;
use rtsp_types::{Message, Response};
use url::Url;

use crate::StatusCode;
use crate::client::RequestBytes;
use crate::framer::Versions;
use crate::inlet::{Inflow, Inlet};
use crate::limits::RtspLimits;
use crate::start_version::{Family, StartVersion};
use crate::v2::value::Veiled;
use crate::v2::{
    Answer, CSeq, Client, ClientConfig, ClientError, Event as ClientEvent, HeaderLimits, Reading,
    RequestId, Security,
};

/// What a [`Probe`] is built from.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ProbeConfig {
    client: ClientConfig,
    resource: Veiled,
    security: Security,
    limits: RtspLimits,
}

impl ProbeConfig {
    /// A probe of the server that `resource` is on. `client` is the configuration of the [`Client`] it
    /// becomes if the server speaks 2.0. `limits` bounds what is read before there is an answer
    /// (`max_head_bytes`, and `max_inbound_bytes` for all of it).
    #[must_use]
    pub const fn new(
        client: ClientConfig,
        resource: Url,
        security: Security,
        limits: RtspLimits,
    ) -> Self {
        Self {
            client,
            resource: Veiled(resource),
            security,
            limits,
        }
    }
}

/// Why a probe got no answer.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoAnswerReason {
    /// The connection ended: the host said so with [`Probe::on_closed`].
    Closed,
    /// The timeout passed.
    TimedOut,
    /// What came cannot be read as an RTSP response, or it is an answer in a version that is neither
    /// 1.x nor 2.x.
    Unreadable,
    /// More than the caller's cap arrived without an answer.
    TooMuch,
}

impl NoAnswerReason {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Closed => "connection closed",
            Self::TimedOut => "timed out",
            Self::Unreadable => "unreadable",
            Self::TooMuch => "too much",
        }
    }
}

broadcast_core::impl_spec_display!(NoAnswerReason);

/// Why the server is taken to speak RTSP 1.0.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V1Cause {
    /// The answer was a response in RTSP/1.x.
    AnsweredInRtsp1,
    /// The answer was 505 in another version.
    VersionNotSupported,
}

impl V1Cause {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AnsweredInRtsp1 => "answered in RTSP/1.x",
            Self::VersionNotSupported => "505 in another version",
        }
    }
}

broadcast_core::impl_spec_display!(V1Cause);

/// What the probe found out.
#[non_exhaustive]
pub enum ProbeOutcome {
    /// The server speaks RTSP 2.0. The connection goes on as `client`, which has read everything that
    /// arrived and wrote the probe's request already.
    #[non_exhaustive]
    V2 {
        /// The client, connected.
        client: Box<Client>,
        /// The answer to the OPTIONS.
        options: Box<Answer>,
        /// What the client reported before that answer, in order; what came after is still in the client.
        events: Vec<ClientEvent>,
    },
    /// The server speaks RTSP 1.0, and the connection can go on with a 1.0 session.
    #[non_exhaustive]
    V1 {
        /// The status of the answer.
        status: StatusCode,
        /// What made it 1.0.
        cause: V1Cause,
        /// The first `CSeq` that 1.0 may use: the probe used the one before.
        next_cseq: u32,
        /// Bytes that arrived after the answer, for the 1.0 session to read first.
        leftover: Vec<u8>,
    },
    /// No answer.
    NoAnswer(NoAnswerReason),
}

impl core::fmt::Debug for ProbeOutcome {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::V2 {
                client,
                options,
                events,
            } => f
                .debug_struct("V2")
                .field("client", client)
                .field("options", options)
                .field("events", events)
                .finish(),
            Self::V1 {
                status,
                cause,
                next_cseq,
                leftover,
            } => f
                .debug_struct("V1")
                .field("status", status)
                .field("cause", cause)
                .field("next_cseq", next_cseq)
                .field("leftover_bytes", &leftover.len())
                .finish(),
            Self::NoAnswer(reason) => f.debug_tuple("NoAnswer").field(reason).finish(),
        }
    }
}

/// What the host does to the connection: [`broadcast_net::connection::Action`] over
/// [`RequestBytes`].
pub type ProbeAction = broadcast_net::connection::Action<RequestBytes>;

/// A probe cannot do what was asked.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    /// The request could not be made.
    #[error(transparent)]
    Client(#[from] ClientError),
    /// The probe has its outcome already.
    #[error("the probe is over")]
    Over,
}

/// What a [`Probe`] reports.
#[non_exhaustive]
#[derive(Debug)]
pub enum Event {
    /// What the probe found out. It is told once, before
    /// [`Action::Close`](broadcast_net::connection::Action::Close) when the connection is closed.
    Outcome(Box<ProbeOutcome>),
}

/// The probe of one connection. It implements [`Connection`](broadcast_net::connection::Connection):
/// feed the bytes with [`on_data`](broadcast_net::connection::Connection::on_data), take the acts
/// with [`poll`](broadcast_net::connection::Connection::poll), and read what it found out as
/// [`Event::Outcome`] from
/// [`next_event`](broadcast_net::connection::Connection::next_event).
pub struct Probe {
    header: HeaderLimits,
    max_inbound_bytes: usize,
    deadline: Option<Instant>,
    client: Option<Client>,
    options: RequestId,
    cseq: CSeq,
    inlet: Inlet,
    received: Vec<u8>,
    actions: VecDeque<ProbeAction>,
    events: VecDeque<Event>,
    /// There is or was an outcome.
    is_over: bool,
    /// The close is still to be polled.
    closing: bool,
}

impl core::fmt::Debug for Probe {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Probe")
            .field("deadline", &self.deadline)
            .field("received_bytes", &self.received.len())
            .field("actions", &self.actions)
            .field("events", &self.events)
            .finish_non_exhaustive()
    }
}

enum Verdict {
    V2,
    V1(StatusCode, V1Cause),
    Ignore,
    OtherVersion,
}

impl Probe {
    /// Starts the probe on a connection that was just made at `now`. Write what [`poll`](Self::poll)
    /// gives before waiting for the answer, which may take `answer_within`, the caller's number.
    ///
    /// # Errors
    /// [`ProbeError::Client`] when the request cannot be made.
    pub fn new(
        config: ProbeConfig,
        answer_within: Duration,
        now: Instant,
    ) -> Result<Self, ProbeError> {
        let header = config.client.limits.header;
        let cseq = config.client.first_cseq;
        let mut client = Client::new(config.client);
        client.on_connected(config.security, now)?;
        let request = client.options(None, &config.resource, now)?;
        let mut actions = VecDeque::new();
        while let Some(action) = client.poll(now) {
            if let broadcast_net::connection::Action::Send(bytes) = action {
                actions.push_back(broadcast_net::connection::Action::Send(bytes));
            }
        }
        Ok(Self {
            inlet: Inlet::new(&config.limits).with_versions(Versions::Any),
            header,
            max_inbound_bytes: config.limits.max_inbound_bytes,
            deadline: now.checked_add(answer_within),
            client: Some(client),
            options: request,
            cseq,
            received: Vec::new(),
            actions,
            events: VecDeque::new(),
            is_over: false,
            closing: false,
        })
    }

    /// When the answer is overdue; `None` once there is an outcome.
    #[must_use]
    pub const fn next_deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// The next thing to do to the connection. [`Action::Close`](broadcast_net::connection::Action::Close)
    /// follows the outcome once every event is read, when the probe gave the connection up.
    pub fn poll(&mut self, _now: Instant) -> Option<ProbeAction> {
        if let Some(action) = self.actions.pop_front() {
            return Some(action);
        }
        if self.closing && self.events.is_empty() {
            self.closing = false;
            return Some(broadcast_net::connection::Action::Close);
        }
        None
    }

    /// The outcome, once it is there: one [`Event::Outcome`].
    pub fn next_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// The host reached [`next_deadline`](Self::next_deadline). Too early does nothing.
    pub fn on_deadline(&mut self, now: Instant) {
        if self.deadline.is_some_and(|due| due <= now) {
            self.give_up(NoAnswerReason::TimedOut, true);
        }
    }

    /// The connection ended: a read of zero bytes, or an error. Nothing happens once there is an
    /// outcome, which has the connection.
    pub fn on_closed(&mut self, _now: Instant) {
        if !self.is_over {
            self.give_up(NoAnswerReason::Closed, false);
        }
    }

    /// Bytes arrived, in a piece of any size. An empty piece says nothing: the end of the connection is
    /// [`on_closed`](Self::on_closed).
    ///
    /// The outcome does not depend on how the bytes were cut. More than the caller's
    /// `max_inbound_bytes` are not looked at.
    ///
    /// # Errors
    /// [`ProbeError::Over`] once there is an outcome, also after it was taken: the bytes are for the
    /// client or the 1.0 session.
    pub fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), ProbeError> {
        if self.is_over {
            return Err(ProbeError::Over);
        }
        let room = self.max_inbound_bytes.saturating_sub(self.received.len());
        let (seen, unseen) = data.split_at(data.len().min(room));
        self.received.extend_from_slice(seen);
        self.inlet.push(seen);
        loop {
            match self.inlet.next() {
                Ok(Some(Inflow::Message(Message::Response(response)))) => {
                    match self.judge(&response) {
                        Verdict::Ignore => {}
                        Verdict::V1(status, cause) => {
                            self.decide_v1(status, cause, unseen);
                            return Ok(());
                        }
                        Verdict::V2 => {
                            self.decide_v2(unseen, now);
                            return Ok(());
                        }
                        Verdict::OtherVersion => {
                            self.give_up(NoAnswerReason::Unreadable, true);
                            return Ok(());
                        }
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    self.give_up(NoAnswerReason::Unreadable, true);
                    return Ok(());
                }
            }
        }
        if !unseen.is_empty() {
            self.give_up(NoAnswerReason::TooMuch, true);
        }
        Ok(())
    }

    fn judge(&self, response: &Response<Vec<u8>>) -> Verdict {
        let cseq = response
            .header(&headers::CSEQ)
            .and_then(|value| read_cseq(value.as_str(), &self.header));
        let is_ours = cseq == Some(self.cseq);
        let may_be_ours = is_ours || cseq.is_none();
        // The client takes no answer without a status code either (such as 000).
        let Some(status) = StatusCode::from_wire(response.status()) else {
            return Verdict::Ignore;
        };
        if status.is_informational() {
            return Verdict::Ignore;
        }
        match self.inlet.version().map(StartVersion::family) {
            Some(Family::Rtsp1) if may_be_ours => Verdict::V1(status, V1Cause::AnsweredInRtsp1),
            Some(Family::Rtsp2 | Family::Other)
                if may_be_ours && status == StatusCode::RTSPVersionNotSupported =>
            {
                Verdict::V1(status, V1Cause::VersionNotSupported)
            }
            Some(Family::Rtsp2) if is_ours => Verdict::V2,
            Some(Family::Other) if is_ours => Verdict::OtherVersion,
            _ => Verdict::Ignore,
        }
    }

    /// What was received behind the answer.
    fn behind_the_answer(&self, unseen: &[u8]) -> Vec<u8> {
        let (_, behind) = self.received.split_at(self.answer_end());
        [behind, unseen].concat()
    }

    fn answer_end(&self) -> usize {
        let consumed = usize::try_from(self.inlet.consumed()).unwrap_or(usize::MAX);
        consumed.min(self.received.len())
    }

    fn decide_v1(&mut self, status: StatusCode, cause: V1Cause, unseen: &[u8]) {
        let leftover = self.behind_the_answer(unseen);
        self.finish(
            ProbeOutcome::V1 {
                status,
                cause,
                next_cseq: self.cseq.get().saturating_add(1),
                leftover,
            },
            false,
        );
    }

    fn decide_v2(&mut self, unseen: &[u8], now: Instant) {
        let Some(mut client) = self.client.take() else {
            return;
        };
        let after = self.behind_the_answer(unseen);
        let answer = &self.received[..self.answer_end()];
        if client.on_data(answer, now).is_err() {
            return self.give_up(NoAnswerReason::Unreadable, true);
        }
        let mut events = Vec::new();
        while let Some(event) = client.next_event() {
            let is_ours =
                matches!(&event, ClientEvent::Response { request, .. } if *request == self.options);
            if !is_ours {
                events.push(event);
                continue;
            }
            if let ClientEvent::Response { answer, .. } = event {
                // What is wrong behind the answer is in the events of the client.
                let _ = client.on_data(&after, now);
                return self.finish(
                    ProbeOutcome::V2 {
                        client: Box::new(client),
                        options: answer,
                        events,
                    },
                    false,
                );
            }
        }
        self.give_up(NoAnswerReason::Unreadable, true);
    }

    fn give_up(&mut self, why: NoAnswerReason, close: bool) {
        self.finish(ProbeOutcome::NoAnswer(why), close);
    }

    fn finish(&mut self, outcome: ProbeOutcome, close: bool) {
        self.client = None;
        self.received = Vec::new();
        self.deadline = None;
        self.is_over = true;
        self.closing = close;
        self.events.push_back(Event::Outcome(Box::new(outcome)));
    }
}

/// The number as the client reads it, so that the two agree on whose the answer is.
fn read_cseq(value: &str, limits: &HeaderLimits) -> Option<CSeq> {
    let parsed = CSeq::parse(value, limits, Reading::BestEffort).ok()?;
    Some(*parsed.value())
}

impl broadcast_net::connection::Connection for Probe {
    type Event = Event;
    type Bytes = RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        let _ = Probe::on_data(self, data, now);
    }

    fn on_closed(&mut self, now: Instant) {
        Probe::on_closed(self, now);
    }

    fn on_deadline(&mut self, now: Instant) {
        Probe::on_deadline(self, now);
    }

    fn poll(&mut self, now: Instant) -> Option<ProbeAction> {
        Probe::poll(self, now)
    }

    fn next_event(&mut self) -> Option<Event> {
        Probe::next_event(self)
    }

    fn next_deadline(&self) -> Option<Instant> {
        Probe::next_deadline(self)
    }

    fn queued(&self) -> usize {
        self.actions
            .iter()
            .map(|action| match action {
                broadcast_net::connection::Action::Send(bytes) => bytes.len(),
                _ => 0,
            })
            .sum()
    }
}
