//! What one connection has to send and to tell until the host takes it, and where the connection
//! is in its life: the half of a [`Connection`](super::Connection) that every engine of a byte
//! stream writes the same way.

use alloc::collections::VecDeque;

use super::Action;

/// Where a connection is in its life: the one field that says whether it is over.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Not connected yet: [`Outbox::open`] has not been called.
    Idle,
    /// The connection is up.
    Open,
    /// The connection ended and its last event is queued. `close` is true when the engine ended
    /// it and [`Action::Close`] is still to be given; false when the host said it closed the
    /// connection and nothing is left to close.
    Ended {
        /// [`Action::Close`] is still to be given.
        close: bool,
    },
    /// [`Action::Close`] was handed out: nothing more is taken, sent or told.
    Closed,
}

impl Phase {
    /// The connection is up.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }

    /// The connection ended, whoever ended it.
    #[must_use]
    pub const fn is_over(self) -> bool {
        !matches!(self, Self::Idle | Self::Open)
    }
}

/// The bytes of the [`Action::Send`]s an engine has queued, the events it has to tell, and the
/// [`Phase`] of its connection. `B` is what a send carries (`Connection::Bytes`).
///
/// [`poll`](Self::poll) gives the queued bytes first, then [`Action::Close`] once the events are
/// read and the engine ended the connection with [`end`](Self::end). When the host said the
/// connection is closed ([`end_by_host`](Self::end_by_host)) the queue is dropped and nothing is
/// left to close. Events are taken only while the connection is open, so what an engine tells
/// after its last event is ignored.
///
/// ```
/// use broadcast_net::connection::{Action, Outbox};
///
/// let mut outbox: Outbox<&str> = Outbox::new();
/// assert!(outbox.open());
/// outbox.push_send(vec![1, 2, 3]);
/// outbox.end("done");
/// assert_eq!(outbox.queued(), 3);
/// assert_eq!(outbox.poll(), Some(Action::Send(vec![1, 2, 3])));
/// assert_eq!(outbox.poll(), None, "the event is read before Close");
/// assert_eq!(outbox.next_event(), Some("done"));
/// assert_eq!(outbox.poll(), Some(Action::Close));
/// assert_eq!(outbox.poll(), None);
/// ```
#[derive(Debug)]
pub struct Outbox<E, B = alloc::vec::Vec<u8>> {
    sends: VecDeque<B>,
    queued: usize,
    events: VecDeque<E>,
    phase: Phase,
}

impl<E, B: AsRef<[u8]>> Outbox<E, B> {
    /// An outbox of a connection that is not up yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sends: VecDeque::new(),
            queued: 0,
            events: VecDeque::new(),
            phase: Phase::Idle,
        }
    }

    /// The connection is up. `false` when it was up before or has ended: a connection is used
    /// once.
    pub const fn open(&mut self) -> bool {
        let fresh = matches!(self.phase, Phase::Idle);
        if fresh {
            self.phase = Phase::Open;
        }
        fresh
    }

    /// Where the connection is.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// Bytes of the sends that [`poll`](Self::poll) has not given yet (rule 7 of the contract).
    #[must_use]
    pub const fn queued(&self) -> usize {
        self.queued
    }

    /// Queues bytes to send. Nothing is queued for an empty slice.
    pub fn push_send(&mut self, bytes: B) {
        let len = bytes.as_ref().len();
        if len > 0 {
            self.queued += len;
            self.sends.push_back(bytes);
        }
    }

    /// Queues an event, unless the connection is not open.
    pub fn push_event(&mut self, event: E) {
        if self.phase.is_open() {
            self.events.push_back(event);
        }
    }

    /// The engine ends the connection, once: `event` is the last event, and [`Action::Close`]
    /// follows when it is read. Does nothing when the connection is not open.
    pub fn end(&mut self, event: E) {
        if self.phase.is_open() {
            self.phase = Phase::Ended { close: true };
            self.events.push_back(event);
        }
    }

    /// The host said the connection is closed: nothing is sent or closed any more. When the
    /// engine had not ended it, `event` is the end, told once; when it had, the pending close is
    /// only cancelled. The events from before stay. Does nothing before [`open`](Self::open).
    pub fn end_by_host(&mut self, event: impl FnOnce() -> E) {
        match self.phase {
            Phase::Idle => return,
            Phase::Open => self.events.push_back(event()),
            Phase::Ended { .. } | Phase::Closed => {}
        }
        if self.phase != Phase::Closed {
            self.phase = Phase::Ended { close: false };
        }
        self.sends.clear();
        self.queued = 0;
    }

    /// The next thing the host has to do: the queued bytes first, then [`Action::Close`] once the
    /// events are read and the engine ended the connection.
    pub fn poll(&mut self) -> Option<Action<B>> {
        if let Some(bytes) = self.sends.pop_front() {
            self.queued -= bytes.as_ref().len();
            return Some(Action::Send(bytes));
        }
        let Phase::Ended { close } = self.phase else {
            return None;
        };
        if !self.events.is_empty() {
            return None;
        }
        self.phase = Phase::Closed;
        close.then_some(Action::Close)
    }

    /// The next event, until `None`.
    pub fn next_event(&mut self) -> Option<E> {
        self.events.pop_front()
    }
}

impl<E, B: AsRef<[u8]>> Default for Outbox<E, B> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;

    fn open() -> Outbox<&'static str> {
        let mut outbox = Outbox::new();
        assert!(outbox.open());
        outbox
    }

    #[test]
    fn a_connection_is_opened_once() {
        let mut outbox = open();
        assert!(!outbox.open());
        outbox.end("over");
        assert!(!outbox.open());
    }

    #[test]
    fn sends_come_in_order_and_queued_counts_what_is_not_polled() {
        let mut outbox = open();
        outbox.push_send(vec![1, 2]);
        outbox.push_send(Vec::new());
        outbox.push_send(vec![3]);
        assert_eq!(outbox.queued(), 3);
        assert_eq!(outbox.poll(), Some(Action::Send(vec![1, 2])));
        assert_eq!(outbox.queued(), 1);
        assert_eq!(outbox.poll(), Some(Action::Send(vec![3])));
        assert_eq!((outbox.queued(), outbox.poll()), (0, None));
    }

    #[test]
    fn close_waits_for_the_last_event_and_is_given_once() {
        let mut outbox = open();
        outbox.push_event("a");
        outbox.end("last");
        outbox.end("again");
        outbox.push_event("late");
        assert_eq!(outbox.poll(), None);
        assert_eq!(outbox.next_event(), Some("a"));
        assert_eq!(outbox.poll(), None);
        assert_eq!(outbox.next_event(), Some("last"));
        assert_eq!(outbox.next_event(), None);
        assert_eq!(outbox.poll(), Some(Action::Close));
        assert_eq!(outbox.phase(), Phase::Closed);
        assert_eq!(outbox.poll(), None);
    }

    #[test]
    fn the_host_closing_tells_the_end_once_and_drops_the_queue() {
        let mut outbox = open();
        outbox.push_send(vec![1]);
        outbox.push_event("before");
        outbox.end_by_host(|| "closed");
        outbox.end_by_host(|| "twice");
        assert_eq!(outbox.queued(), 0);
        assert_eq!(outbox.poll(), None, "events first, and nothing to close");
        assert_eq!(outbox.next_event(), Some("before"));
        assert_eq!(outbox.next_event(), Some("closed"));
        assert_eq!(outbox.next_event(), None);
        assert_eq!(outbox.poll(), None);
        assert_eq!(outbox.phase(), Phase::Closed);
    }

    #[test]
    fn the_host_closing_after_the_engine_ended_only_cancels_the_close() {
        let mut outbox = open();
        outbox.push_send(vec![1]);
        outbox.end("engine");
        outbox.end_by_host(|| "host");
        assert_eq!((outbox.queued(), outbox.poll()), (0, None));
        assert_eq!(outbox.next_event(), Some("engine"));
        assert_eq!(outbox.next_event(), None);
        assert_eq!(outbox.poll(), None);
        assert_eq!(outbox.phase(), Phase::Closed);
    }

    #[test]
    fn the_host_closing_a_connection_never_up_or_already_closed_changes_nothing() {
        let mut outbox: Outbox<&str> = Outbox::new();
        outbox.push_send(vec![1]);
        outbox.end_by_host(|| "never");
        assert_eq!((outbox.phase(), outbox.queued()), (Phase::Idle, 1));
        outbox.open();
        outbox.end("engine");
        assert_eq!(outbox.next_event(), Some("engine"));
        assert_eq!(outbox.poll(), Some(Action::Send(vec![1])));
        assert_eq!(outbox.poll(), Some(Action::Close));
        outbox.end_by_host(|| "after");
        assert_eq!((outbox.phase(), outbox.next_event()), (Phase::Closed, None));
    }

    #[test]
    fn events_are_taken_only_while_open() {
        let mut outbox: Outbox<&str> = Outbox::new();
        outbox.push_event("early");
        outbox.end("early end");
        assert_eq!(outbox.next_event(), None);
        assert!(!outbox.phase().is_over());
    }
}
