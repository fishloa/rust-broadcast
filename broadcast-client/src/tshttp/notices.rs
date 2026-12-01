use alloc::vec::Vec;
use core::time::Duration;

use broadcast_common::stage::Timestamp;

/// When a stalled source repeats its stall notice: the first one at once, then one every `repeat`
/// that grows by `growth` after each, shared by every source that reports a stall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StallNotices {
    repeat: Duration,
    growth: u32,
    step: Duration,
    armed: bool,
    next: Option<Timestamp>,
}

impl StallNotices {
    pub(crate) fn new(repeat: Duration, growth: u32) -> Self {
        Self {
            repeat,
            growth,
            step: repeat,
            armed: false,
            next: None,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.step = self.repeat;
        self.armed = false;
        self.next = None;
    }

    pub(crate) fn armed(&self) -> bool {
        self.armed
    }

    pub(crate) fn next(&self) -> Option<Timestamp> {
        self.next
    }

    /// The instants of the notices due at `now`, at most `max` of them. The first call after a
    /// reset is due at `now`; each later one at the instant its predecessor armed.
    pub(crate) fn due(&mut self, now: Timestamp, max: u32) -> Vec<Timestamp> {
        let mut instants = Vec::new();
        if !self.armed {
            self.armed = true;
            self.step = self.repeat;
            self.next = now.checked_add(self.repeat);
            instants.push(now);
            return instants;
        }
        while let Some(at) = self.next
            && now >= at
            && u32::try_from(instants.len()).is_ok_and(|n| n < max)
        {
            instants.push(at);
            self.step = self.step.saturating_mul(self.growth);
            self.next = at.checked_add(self.step);
        }
        instants
    }

    /// Moves a next notice that a burst cut short by its cap left behind `now` to after it.
    pub(crate) fn rearm_ahead(&mut self, now: Timestamp) {
        if self.next.is_some_and(|at| now >= at) {
            self.next = now.checked_add(self.step);
        }
    }
}
