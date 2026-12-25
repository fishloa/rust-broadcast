//! The version probe: which RTSP version does the server on this connection speak?
//!
//! RFC 7826 Appendix H: "Clients implementing RTSP 2.0 MAY use an OPTIONS request with an
//! RTSP-Version of "RTSP/2.0" to determine whether a server supports RTSP 2.0. If the server responds
//! with either an RTSP-Version of "RTSP/1.0" or a status code of 505 (RTSP Version Not Supported), the
//! client will have to use RTSP 1.0 requests" (`private/specs-verified/rtp/rtsp2/`). The request names
//! the resource, not `*`, which would ask the next hop (§7.1).
//!
//! | The server answers | [`ProbeOutcome`] |
//! |---|---|
//! | `RTSP/2.x`, any status but 505 | [`ProbeOutcome::V2`]: the connection is already a [`Client`] |
//! | `RTSP/1.0`, any status, or 505 in any version | [`ProbeOutcome::V1`]: go on with a 1.0 session on this connection |
//! | closes, resets, or says nothing until the caller's timeout | [`ProbeOutcome::NoAnswer`] |
//!
//! Nothing is decided for the caller. A [`Probe`] never falls back by itself, and a connection that
//! got no answer is not tried again with 1.0: whether to reconnect with 1.0 is the caller's call. **A
//! party on the path can force [`ProbeOutcome::V1`] by answering in 1.0, or [`ProbeOutcome::NoAnswer`]
//! by dropping the request**, and RTSP 1.0 offers Basic over plain TCP. A caller that has credentials
//! it would not send in the clear, or that wants RTSP 2.0 or nothing, must treat both outcomes as a
//! refusal, and not as proof that the server cannot do better.
//!
//! The request carries no credentials. An answer counts for the probe only if its `CSeq` is the
//! probe's; an answer in 2.0 without one is noise. A 1.0 server that leaves the `CSeq` out of its
//! answer is still heard, since some 1.0 servers do.
//!
//! What follows the answer on the wire is not lost. For 2.0 it is read by the [`Client`] handed over;
//! for 1.0 it is [`ProbeOutcome::V1::leftover`]. The `CSeq` of the probe is 1.0's too:
//! [`ProbeOutcome::V1::next_cseq`] is the first number the 1.0 session may use.

use core::time::Duration;

use broadcast_net::timeouts::Timeouts;
use std::collections::VecDeque;

use broadcast_core::stage::Instant;
use rtsp_types::headers;
use rtsp_types::{Message, Response, Version};
use url::Url;

use crate::StatusCode;
use crate::framer::parse_message;
use crate::inlet::{Inflow, Inlet};
use crate::limits::RtspLimits;
use crate::v2::{Answer, Client, ClientConfig, ClientError, Event, RequestId, Security};

/// What a [`Probe`] is built from.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ProbeConfig {
    client: ClientConfig,
    resource: Url,
    security: Security,
    limits: RtspLimits,
    timeout: Duration,
}

impl ProbeConfig {
    /// A probe of the server that `resource` is on. `client` is the configuration of the [`Client`] it
    /// becomes if the server speaks 2.0. `limits` bounds what is held before an answer is whole
    /// (`max_head_bytes`, `max_inbound_bytes`), and `timeouts.handshake` is how long the answer may
    /// take, counted from the start of the probe: the caller's numbers.
    #[must_use]
    pub const fn new(
        client: ClientConfig,
        resource: Url,
        security: Security,
        limits: RtspLimits,
        timeouts: Timeouts,
    ) -> Self {
        Self {
            client,
            resource,
            security,
            limits,
            timeout: timeouts.handshake,
        }
    }
}

/// Why a probe got no answer.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoAnswerReason {
    /// The connection ended.
    Closed,
    /// The timeout passed.
    TimedOut,
    /// What came cannot be read as an RTSP response.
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
    /// The answer was an RTSP/1.0 response.
    AnsweredInRtsp1,
    /// The answer was 505 in RTSP/2.x.
    VersionNotSupported,
}

impl V1Cause {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::AnsweredInRtsp1 => "answered in RTSP/1.0",
            Self::VersionNotSupported => "505 in RTSP/2.0",
        }
    }
}

broadcast_core::impl_spec_display!(V1Cause);

/// What the probe found out.
#[non_exhaustive]
#[derive(Debug)]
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
        events: Vec<Event>,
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

/// What the host does to the connection.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub enum ProbeAction {
    /// Write these bytes, whole.
    Write(Vec<u8>),
    /// Close the connection: the probe has no more use for it.
    Close,
}

impl core::fmt::Debug for ProbeAction {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Write(bytes) => write!(f, "Write({} bytes)", bytes.len()),
            Self::Close => f.write_str("Close"),
        }
    }
}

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

/// The probe of one connection.
#[derive(Debug)]
pub struct Probe {
    limits: RtspLimits,
    deadline: Option<Instant>,
    client: Option<Client>,
    options: RequestId,
    cseq: u32,
    inlet: Inlet,
    received: Vec<u8>,
    actions: VecDeque<ProbeAction>,
    outcome: Option<ProbeOutcome>,
}

enum Verdict {
    V2,
    V1(V1Cause),
    Ignore,
}

impl Probe {
    /// Starts the probe on a connection that was just made at `now`. Write what [`poll`](Self::poll)
    /// gives before waiting for the answer.
    ///
    /// # Errors
    /// [`ProbeError::Client`] when the request cannot be made.
    pub fn new(config: ProbeConfig, now: Instant) -> Result<Self, ProbeError> {
        let mut client = Client::new(config.client);
        client.on_connected(config.security, now)?;
        let request = client.options(None, &config.resource, now)?;
        let mut actions = VecDeque::new();
        let mut cseq = None;
        while let Some(action) = client.poll() {
            if let crate::v2::Action::Write(bytes) = action {
                cseq = cseq.or_else(|| cseq_of(bytes.as_slice()));
                actions.push_back(ProbeAction::Write(bytes.into_bytes()));
            }
        }
        Ok(Self {
            inlet: Inlet::new(&config.limits),
            limits: config.limits,
            deadline: now.checked_add(config.timeout),
            client: Some(client),
            options: request,
            cseq: cseq.unwrap_or_default(),
            received: Vec::new(),
            actions,
            outcome: None,
        })
    }

    /// The next thing to do to the connection.
    pub fn poll(&mut self) -> Option<ProbeAction> {
        self.actions.pop_front()
    }

    /// When the answer is overdue; `None` once there is an outcome.
    #[must_use]
    pub const fn next_deadline(&self) -> Option<Instant> {
        if self.outcome.is_some() {
            return None;
        }
        self.deadline
    }

    /// The host reached [`next_deadline`](Self::next_deadline). Too early does nothing.
    pub fn on_deadline(&mut self, now: Instant) {
        if self.outcome.is_none() && self.deadline.is_some_and(|due| due <= now) {
            self.give_up(NoAnswerReason::TimedOut, true);
        }
    }

    /// The connection ended before an answer.
    pub fn on_closed(&mut self) {
        if self.outcome.is_none() {
            self.give_up(NoAnswerReason::Closed, false);
        }
    }

    /// Bytes arrived, in a piece of any size.
    ///
    /// # Errors
    /// [`ProbeError::Over`] when the outcome is there already.
    pub fn on_data(&mut self, data: &[u8], now: Instant) -> Result<(), ProbeError> {
        if self.outcome.is_some() {
            return Err(ProbeError::Over);
        }
        self.received.extend_from_slice(data);
        self.inlet.push(data);
        loop {
            match self.inlet.next() {
                Ok(Some(Inflow::Message(Message::Response(response)))) => {
                    match self.judge(&response) {
                        Verdict::Ignore => {}
                        Verdict::V1(cause) => {
                            self.decide_v1(&response, cause);
                            return Ok(());
                        }
                        Verdict::V2 => {
                            self.decide_v2(now);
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
        if self
            .inlet
            .check_backlog(self.limits.max_inbound_bytes)
            .is_err()
            || self.received.len() > self.limits.max_inbound_bytes
        {
            self.give_up(NoAnswerReason::TooMuch, true);
        }
        Ok(())
    }

    /// The outcome, once, when there is one.
    pub fn take_outcome(&mut self) -> Option<ProbeOutcome> {
        self.outcome.take()
    }

    /// Whether [`take_outcome`](Self::take_outcome) has something.
    #[must_use]
    pub const fn has_outcome(&self) -> bool {
        self.outcome.is_some()
    }

    fn judge(&self, response: &Response<Vec<u8>>) -> Verdict {
        let cseq = response
            .header(&headers::CSEQ)
            .and_then(|value| value.as_str().trim().parse::<u32>().ok());
        let status = StatusCode::from_wire(response.status());
        let is_ours = cseq == Some(self.cseq);
        match response.version() {
            Version::V1_0 if cseq.is_none() || is_ours => V1Cause::AnsweredInRtsp1.into(),
            Version::V2_0 if is_ours => match status {
                Some(StatusCode::RTSPVersionNotSupported) => V1Cause::VersionNotSupported.into(),
                _ if response.status().is_informational() => Verdict::Ignore,
                _ => Verdict::V2,
            },
            _ => Verdict::Ignore,
        }
    }

    fn decide_v1(&mut self, response: &Response<Vec<u8>>, cause: V1Cause) {
        let consumed = usize::try_from(self.inlet.consumed()).unwrap_or(usize::MAX);
        let leftover = self.received.get(consumed..).unwrap_or_default().to_vec();
        let status = StatusCode::from_wire(response.status()).unwrap_or(StatusCode::BadRequest);
        self.finish(ProbeOutcome::V1 {
            status,
            cause,
            next_cseq: self.cseq.saturating_add(1),
            leftover,
        });
    }

    fn decide_v2(&mut self, now: Instant) {
        let Some(mut client) = self.client.take() else {
            return;
        };
        let consumed = usize::try_from(self.inlet.consumed()).unwrap_or(usize::MAX);
        let (answer, after) = self.received.split_at(consumed.min(self.received.len()));
        if client.on_data(answer, now).is_err() {
            return self.give_up(NoAnswerReason::Unreadable, true);
        }
        let _ = client.on_data(after, now);
        let mut events = Vec::new();
        while let Some(event) = client.next_event() {
            let is_ours =
                matches!(&event, Event::Response { request, .. } if *request == self.options);
            if !is_ours {
                events.push(event);
                continue;
            }
            if let Event::Response { answer, .. } = event {
                return self.finish(ProbeOutcome::V2 {
                    client: Box::new(client),
                    options: answer,
                    events,
                });
            }
        }
        self.give_up(NoAnswerReason::Unreadable, true);
    }

    fn give_up(&mut self, why: NoAnswerReason, close: bool) {
        if close {
            self.actions.push_back(ProbeAction::Close);
        }
        self.finish(ProbeOutcome::NoAnswer(why));
    }

    fn finish(&mut self, outcome: ProbeOutcome) {
        self.client = None;
        self.received = Vec::new();
        self.deadline = None;
        self.outcome = Some(outcome);
    }
}

impl From<V1Cause> for Verdict {
    fn from(cause: V1Cause) -> Self {
        Self::V1(cause)
    }
}

fn cseq_of(request: &[u8]) -> Option<u32> {
    let (Message::Request(request), _) = parse_message(request).ok()? else {
        return None;
    };
    let value = request.header(&headers::CSEQ)?;
    value.as_str().trim().parse().ok()
}
