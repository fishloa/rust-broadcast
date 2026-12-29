//! The wake a pull source has asked its host for.

use broadcast_core::stage::Instant;

use crate::events::Action;

/// The deadline of the wake the host was last asked for.
///
/// The wake names the deadline itself, so it can never fire before it. A wake the clock has
/// already reached is due now, not pending, and the send that reads it arms the next one;
/// arming it again would only queue a wake the session drops on the same poll. A wake still in
/// the future that lands before the deadline is kept: the deadline that matters is the earlier.
#[derive(Default)]
pub(crate) struct WakeSlot {
    asked: Option<Instant>,
}

impl WakeSlot {
    #[cfg(test)]
    pub(crate) fn asked_at(at: Option<Instant>) -> Self {
        Self { asked: at }
    }

    pub(crate) fn arm(&mut self, now: Instant, deadline: Instant) -> Option<Action> {
        let outstanding = self
            .asked
            .is_some_and(|at| at == deadline || (now < at && at < deadline));
        (!outstanding).then(|| {
            self.asked = Some(deadline);
            Action::WakeAt(deadline)
        })
    }
}
