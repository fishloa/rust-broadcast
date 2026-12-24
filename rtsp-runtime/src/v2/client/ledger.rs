//! What a session is believed to be, from the requests sent and the answers received (RFC 7826
//! App. B: "the client as needing to track what it believes the server's state will be").
//!
//! A server works through the requests of one connection in the order they were sent and answers in
//! that order (§12), though a client has to pair the answers by number (§18.20). So the requests are
//! kept in sending order until every earlier one is answered, and the state is always computed over
//! that order, whatever order the answers have.

use std::collections::VecDeque;
use std::sync::Arc;

use url::Url;

use super::RequestId;
use crate::Method;
use crate::v2::state::{Refusal, SessionEvent, SessionState, Target};

/// A request that can change the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Setup,
    Play,
    Pause,
    Teardown,
}

impl Operation {
    pub(super) fn of(method: &Method) -> Option<Self> {
        match method {
            Method::Setup => Some(Self::Setup),
            Method::Play => Some(Self::Play),
            Method::Pause => Some(Self::Pause),
            Method::Teardown => Some(Self::Teardown),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct Step {
    request: RequestId,
    operation: Operation,
    uri: Arc<Url>,
    accepted: bool,
    /// For a TEARDOWN that was accepted: whether it was about one stream. While the SETUP of that
    /// stream is unanswered, its URI would pass for the aggregate.
    of_stream: bool,
}

/// A state and the streams that go with it.
#[derive(Debug, Clone)]
pub(super) struct Standing {
    pub(super) state: SessionState,
    pub(super) streams: Vec<Arc<Url>>,
}

impl Standing {
    fn event(&self, operation: Operation, uri: &Url) -> SessionEvent {
        let known = self.streams.iter().any(|stream| **stream == *uri);
        let target = if known {
            Target::Stream
        } else {
            Target::Aggregate
        };
        match operation {
            Operation::Setup if known => SessionEvent::SetupAgainAllowed,
            Operation::Setup => SessionEvent::SetupNew,
            Operation::Play => SessionEvent::Play(target),
            Operation::Pause => SessionEvent::Pause(target),
            Operation::Teardown => SessionEvent::Teardown(target),
        }
    }

    pub(super) fn try_apply(
        &mut self,
        operation: Operation,
        uri: &Arc<Url>,
    ) -> Result<(), Refusal> {
        let event = self.event(operation, uri);
        let next = self.state.on_event(self.streams.len(), event)?;
        if next.streams() == 0 {
            self.streams.clear();
        } else if next.streams() > self.streams.len() {
            self.streams.push(Arc::clone(uri));
        } else if next.streams() < self.streams.len() {
            self.streams.retain(|stream| stream != uri);
        }
        self.state = next.state();
        Ok(())
    }

    /// The server accepted what the tables do not allow, so it knows better.
    fn force(&mut self, operation: Operation, uri: &Arc<Url>) {
        match operation {
            Operation::Setup => self.streams.push(Arc::clone(uri)),
            Operation::Play => self.state = SessionState::Play,
            Operation::Pause => self.state = SessionState::Ready,
            Operation::Teardown => self.streams.retain(|stream| stream != uri),
        }
    }
}

#[derive(Debug)]
pub(super) struct Ledger {
    /// After every request before the first of `steps`.
    settled: Standing,
    steps: VecDeque<Step>,
    /// A TEARDOWN took the last stream, seen once every request before it was answered.
    over: bool,
}

impl Ledger {
    pub(super) const fn new() -> Self {
        Self {
            settled: Standing {
                state: SessionState::Init,
                streams: Vec::new(),
            },
            steps: VecDeque::new(),
            over: false,
        }
    }

    pub(super) const fn is_over(&self) -> bool {
        self.over
    }

    pub(super) fn awaits_teardown(&self) -> bool {
        self.steps
            .iter()
            .any(|step| step.operation == Operation::Teardown)
    }

    /// Whether the session may live on after the TEARDOWN `request`, which was for `uri`. It cannot
    /// after one of the aggregate or of the only stream, but while an earlier request is unanswered
    /// nobody knows how many streams there are.
    pub(super) fn may_outlive(&self, request: RequestId, uri: &Arc<Url>) -> bool {
        let before = || self.steps.iter().take_while(|step| step.request != request);
        let is_stream = self.possible_streams().contains(uri);
        is_stream
            && (before().any(|step| !step.accepted) || self.fold(before(), true).streams.len() > 1)
    }

    /// Every stream the server may have.
    pub(super) fn possible_streams(&self) -> Vec<Arc<Url>> {
        let mut streams = self.settled.streams.clone();
        for step in &self.steps {
            if step.operation == Operation::Setup && !streams.contains(&step.uri) {
                streams.push(Arc::clone(&step.uri));
            }
        }
        streams
    }

    /// The URI of a PLAY or PAUSE that is not about a stream, if one was sent and may have taken
    /// effect: the aggregate control URI, which no answer has confirmed yet.
    pub(super) fn unconfirmed_aggregate(&self) -> Option<Arc<Url>> {
        let streams = self.possible_streams();
        self.steps
            .iter()
            .rev()
            .find(|step| {
                matches!(step.operation, Operation::Play | Operation::Pause)
                    && !streams.contains(&step.uri)
            })
            .map(|step| Arc::clone(&step.uri))
    }

    /// The session if only the accepted requests count.
    pub(super) fn believed(&self) -> Standing {
        self.after(false)
    }

    /// The session once every request sent so far succeeds.
    pub(super) fn projected(&self) -> Standing {
        self.after(true)
    }

    /// The most streams there can be after a SETUP of `uri`, whatever the server answers: a TEARDOWN
    /// that is on its way may fail.
    pub(super) fn most_streams_with(&self, uri: &Arc<Url>) -> usize {
        let streams = self.possible_streams();
        streams.len() + usize::from(!streams.contains(uri))
    }

    fn after(&self, with_unanswered: bool) -> Standing {
        self.fold(self.steps.iter(), with_unanswered)
    }

    fn fold<'s>(&self, steps: impl Iterator<Item = &'s Step>, with_unanswered: bool) -> Standing {
        let mut standing = self.settled.clone();
        for step in steps {
            if step.accepted {
                step.apply_to(&mut standing);
            } else if with_unanswered {
                // A step that is not possible any more, because one before it failed, changes nothing.
                let _ = standing.try_apply(step.operation, &step.uri);
            }
        }
        standing
    }

    pub(super) fn sent(&mut self, request: RequestId, operation: Operation, uri: Arc<Url>) {
        self.steps.push_back(Step {
            request,
            operation,
            uri,
            accepted: false,
            of_stream: false,
        });
    }

    /// The request was sent again, so the server gets to it after the others.
    pub(super) fn sent_again(&mut self, request: RequestId) {
        let place = self.steps.iter().position(|step| step.request == request);
        if let Some(step) = place.and_then(|place| self.steps.remove(place)) {
            self.steps.push_back(step);
        }
    }

    pub(super) fn accepted(&mut self, request: RequestId) {
        let streams = self.possible_streams();
        let step = self.steps.iter_mut().find(|step| step.request == request);
        if let Some(step) = step {
            step.accepted = true;
            step.of_stream = streams.contains(&step.uri);
        }
        self.settle();
    }

    /// The request failed or was lost.
    pub(super) fn failed(&mut self, request: RequestId) {
        self.steps.retain(|step| step.request != request);
        self.settle();
    }

    fn settle(&mut self) {
        while let Some(step) = self.steps.pop_front() {
            if !step.accepted {
                self.steps.push_front(step);
                return;
            }
            step.apply_to(&mut self.settled);
            self.over |=
                step.operation == Operation::Teardown && self.settled.state == SessionState::Init;
        }
    }
}

impl Step {
    fn apply_to(&self, standing: &mut Standing) {
        let is_gone = self.of_stream && !standing.streams.contains(&self.uri);
        if self.operation == Operation::Teardown && is_gone {
            return;
        }
        if standing.try_apply(self.operation, &self.uri).is_err() {
            standing.force(self.operation, &self.uri);
        }
    }
}
