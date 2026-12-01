//! Failure bookkeeping shared by the pull clients and the runtime engines:
//! per-resource consecutive failures, single-purpose attempt counters and the
//! give-up verdict. The limit a count is compared with is always the caller's;
//! nothing here chooses one.

use alloc::collections::BTreeMap;

/// How a fetch failed, as the caller observed it. The one observation the
/// pull-client engines take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Failure {
    /// The server answered with this HTTP status (an error status, or a
    /// success status the caller could not use).
    Status(u16),
    /// Connection refused, reset, or closed before the response completed.
    Transport,
    /// No (complete) response within the caller's deadline.
    Timeout,
    /// The body exceeded the caller's size cap.
    TooLarge,
}

impl Failure {
    /// The failure's label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Failure::Status(_) => "status",
            Failure::Transport => "transport",
            Failure::Timeout => "timeout",
            Failure::TooLarge => "too large",
        }
    }
}

broadcast_core::impl_spec_display!(Failure);

/// The consecutive failures recorded for one resource and the status of the
/// latest one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recorded<S> {
    /// How many failures in a row have been recorded.
    pub count: u32,
    /// What the latest failure reported.
    pub status: S,
}

/// Whether a resource that has failed `count` times in a row is tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    /// Try the resource again.
    Retry,
    /// Stop trying it.
    GiveUp,
}

impl Verdict {
    /// The verdict's label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Verdict::Retry => "retry",
            Verdict::GiveUp => "give up",
        }
    }
}

broadcast_core::impl_spec_display!(Verdict);

/// Consecutive failures per resource. A count is cleared only by
/// [`FailureCounter::clear`] (the resource was delivered, left the window, or
/// was given up on), never by an unrelated delivery such as a playlist or
/// manifest refresh.
#[derive(Debug)]
pub struct FailureCounter<K, S> {
    failures: BTreeMap<K, Recorded<S>>,
}

impl<K: Ord, S> Default for FailureCounter<K, S> {
    fn default() -> Self {
        Self {
            failures: BTreeMap::new(),
        }
    }
}

impl<K: Ord + Copy, S: Copy + Default> FailureCounter<K, S> {
    /// A counter with no failure recorded.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one more failure of `key`, replacing the status of the latest.
    pub fn record(&mut self, key: K, status: S) -> Recorded<S> {
        let entry = self.failures.entry(key).or_insert(Recorded {
            count: 0,
            status: S::default(),
        });
        entry.count = entry.count.saturating_add(1);
        entry.status = status;
        *entry
    }

    /// Forget the failures of `key`.
    pub fn clear(&mut self, key: &K) {
        self.failures.remove(key);
    }

    /// Forget the failures of every resource `keep` rejects.
    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        self.failures.retain(|key, _| keep(key));
    }

    /// Forget every failure.
    pub fn clear_all(&mut self) {
        self.failures.clear();
    }

    /// How many resources have a failure recorded.
    #[must_use]
    pub fn len(&self) -> usize {
        self.failures.len()
    }

    /// Whether no resource has a failure recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.failures.is_empty()
    }
}

/// `count` is how many failures in a row have been recorded. `max == 0` makes
/// the first failure final; `u32::MAX` never gives up in practice.
#[must_use]
pub fn verdict(count: u32, max: u32) -> Verdict {
    if count >= max {
        Verdict::GiveUp
    } else {
        Verdict::Retry
    }
}

/// A saturating attempt counter for one retry loop.
#[derive(Debug, Default)]
pub struct Attempts(u32);

impl Attempts {
    /// Count one more attempt and return the new total.
    pub fn bump(&mut self) -> u32 {
        self.0 = self.0.saturating_add(1);
        self.0
    }

    /// Start counting again from zero.
    pub fn reset(&mut self) {
        self.0 = 0;
    }

    /// Whether no attempt has been counted.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.0 == 0
    }

    /// How many attempts have been counted.
    #[must_use]
    pub fn count(&self) -> u32 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn a_resource_counts_its_own_consecutive_failures() {
        let mut counter = FailureCounter::new();
        assert_eq!(counter.record(1u32, 503u16).count, 1);
        assert_eq!(counter.record(1, 503).count, 2);
        assert_eq!(
            counter.record(2, 0).count,
            1,
            "another resource starts at one"
        );
        assert_eq!(counter.record(1, 503).count, 3);
    }

    #[test]
    fn the_latest_status_wins() {
        let mut counter = FailureCounter::new();
        counter.record(1u32, 404u16);
        let latest = counter.record(1, 0);
        assert_eq!(
            latest,
            Recorded {
                count: 2,
                status: 0
            }
        );
        assert_eq!(counter.record(1, 500).status, 500);
    }

    #[test]
    fn clear_restarts_one_resource_and_leaves_the_others() {
        let mut counter = FailureCounter::new();
        counter.record(1u32, ());
        counter.record(1, ());
        counter.record(2, ());
        counter.clear(&1);
        assert_eq!(counter.record(1, ()).count, 1);
        assert_eq!(counter.record(2, ()).count, 2);
    }

    #[test]
    fn retain_forgets_only_what_it_rejects() {
        let mut counter = FailureCounter::new();
        counter.record(1u32, ());
        counter.record(2, ());
        counter.retain(|key| *key != 1);
        assert_eq!(counter.record(1, ()).count, 1);
        assert_eq!(counter.record(2, ()).count, 2);
    }

    #[test]
    fn clearing_an_unknown_resource_is_a_no_op() {
        let mut counter = FailureCounter::new();
        counter.clear(&9u32);
        assert_eq!(counter.record(9, ()).count, 1);
    }

    #[test]
    fn clear_all_restarts_every_resource() {
        let mut counter = FailureCounter::new();
        counter.record(1u32, ());
        counter.record(2, ());
        assert_eq!(counter.len(), 2);
        counter.clear_all();
        assert!(counter.is_empty());
        assert_eq!(counter.record(1, ()).count, 1);
        assert_eq!(counter.record(2, ()).count, 1);
    }

    #[test]
    fn a_count_saturates_instead_of_wrapping() {
        let mut counter = FailureCounter::new();
        counter.failures.insert(
            1u32,
            Recorded {
                count: u32::MAX,
                status: (),
            },
        );
        assert_eq!(counter.record(1, ()).count, u32::MAX);
    }

    #[test]
    fn the_verdict_gives_up_exactly_at_the_limit() {
        assert_eq!(verdict(1, 3), Verdict::Retry);
        assert_eq!(verdict(2, 3), Verdict::Retry);
        assert_eq!(verdict(3, 3), Verdict::GiveUp);
        assert_eq!(verdict(4, 3), Verdict::GiveUp);
    }

    #[test]
    fn a_zero_limit_makes_the_first_failure_final() {
        assert_eq!(verdict(1, 0), Verdict::GiveUp);
    }

    #[test]
    fn a_maximal_limit_keeps_retrying_for_any_realistic_count() {
        assert_eq!(verdict(1_000_000, u32::MAX), Verdict::Retry);
    }

    #[test]
    fn attempts_count_up_from_one_and_reset_to_zero() {
        let mut attempts = Attempts::default();
        assert!(attempts.is_zero());
        assert_eq!(attempts.bump(), 1);
        assert_eq!(attempts.bump(), 2);
        assert!(!attempts.is_zero());
        assert_eq!(attempts.count(), 2);
        attempts.reset();
        assert!(attempts.is_zero());
        assert_eq!(attempts.bump(), 1);
    }

    #[test]
    fn attempts_saturate() {
        let mut attempts = Attempts(u32::MAX);
        assert_eq!(attempts.bump(), u32::MAX);
    }

    #[test]
    fn a_verdict_names_itself() {
        assert_eq!(Verdict::GiveUp.to_string(), "give up");
    }
}
