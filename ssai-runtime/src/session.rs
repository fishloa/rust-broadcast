//! Per-session ad-break state.
//!
//! Issue #929's design decision: the per-session record is session id ->
//! ad-break decision -> timeline offsets, and it is deliberately **not** a
//! media cursor. Every viewer in a break watches one of a small set of ad
//! assets, and outside a break every viewer sees byte-identical primary
//! content; what differs per session is which URIs appear in that session's
//! rendered playlist. `media-plane`'s "writer cost is O(N) in cursor count"
//! rule is about the shared media rings — a `SessionStore` holds no cursor
//! into any of them, just this one small [`BreakState`] record per session.

use crate::decision::AdBreakDecision;
use crate::error::{Error, Result};
use crate::splice::ConditionedSplicePoint;
use alloc::collections::BTreeMap;
use alloc::string::String;
use broadcast_common::stage::Timestamp;
use core::time::Duration;

/// One session's ad break: the decision being rendered, plus the conditioned
/// splice points it entered (and, once known, resumed) at.
// `AdBreakDecision` is `PartialEq`-only (carries `f64` fields), so this is too.
#[derive(Debug, Clone, PartialEq)]
pub struct BreakState {
    /// The decision being rendered for this break.
    pub decision: AdBreakDecision,
    /// The conditioned splice point the break was entered at.
    pub entered_at: ConditionedSplicePoint,
    /// The conditioned splice point playback resumed at, once known.
    pub resumed_at: Option<ConditionedSplicePoint>,
}

impl BreakState {
    /// Start a new break with no resumption point yet known.
    pub fn new(decision: AdBreakDecision, entered_at: ConditionedSplicePoint) -> Self {
        BreakState {
            decision,
            entered_at,
            resumed_at: None,
        }
    }

    /// Whether [`Self::resumed_at`] has been recorded (the break has ended).
    pub fn is_resumed(&self) -> bool {
        self.resumed_at.is_some()
    }
}

/// The bounds a [`SessionStore`] holds, all chosen by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionLimits {
    /// Sessions tracked at once (at least 1 is enforced).
    pub max_sessions: usize,
    /// `X-SNAP` plus `X-RESTRICT` identifiers one break's decision may carry.
    pub max_decision_items: usize,
    /// Bytes of the decision's `ID` and asset URI taken together.
    pub max_decision_text_bytes: usize,
}

/// Per-session ad-break records.
///
/// A `BTreeMap` keyed by session id: the records here are small (one
/// [`BreakState`] per session, per the module's design decision), so there
/// is no per-peer *media* state to bound with a cursor count the way
/// `media-plane`'s `Trunk` must. The store is nonetheless bounded: it holds at
/// most [`SessionLimits::max_sessions`] sessions, and [`Self::begin_break`] for a new session id
/// past that is [`Error::SessionStoreFull`], so a flood of distinct ids cannot
/// grow it forever. This crate has no clock of its own: the caller feeds the
/// time in with [`Self::advance`] and calls [`Self::expire_idle`] to drop
/// sessions nobody has touched for a while; [`Self::end`] evicts one directly.
#[derive(Debug, Clone)]
pub struct SessionStore {
    sessions: BTreeMap<String, Tracked>,
    limits: SessionLimits,
    now_us: u64,
}

#[derive(Debug, Clone)]
struct Tracked {
    state: BreakState,
    touched_us: u64,
}

impl SessionStore {
    /// An empty store held to the caller's `limits`.
    pub fn new(limits: SessionLimits) -> Self {
        SessionStore {
            sessions: BTreeMap::new(),
            limits: SessionLimits {
                max_sessions: limits.max_sessions.max(1),
                ..limits
            },
            now_us: 0,
        }
    }

    /// Moves the store's clock to `now` (the caller's own monotonic clock, the
    /// `broadcast_common::stage::Timestamp` every sans-IO engine takes; a value
    /// earlier than the current one is ignored). Records touched from now on
    /// carry this time.
    pub fn advance(&mut self, now: Timestamp) {
        self.now_us = self.now_us.max(now.as_micros());
    }

    /// Evicts every session last touched (by [`Self::begin_break`] or
    /// [`Self::resume`]) more than `ttl` before the store's clock; returns
    /// how many were evicted.
    pub fn expire_idle(&mut self, ttl: Duration) -> usize {
        let ttl_us = u64::try_from(ttl.as_micros()).unwrap_or(u64::MAX);
        let before = self.sessions.len();
        let now = self.now_us;
        self.sessions
            .retain(|_, t| now.saturating_sub(t.touched_us) <= ttl_us);
        before - self.sessions.len()
    }

    /// Start a break for `session_id`. Errors with
    /// [`Error::BreakAlreadyActive`] if the session already has an
    /// unresumed break — call [`Self::resume`] or [`Self::end`] first — and
    /// with [`Error::SessionStoreFull`] if `session_id` is new and the store
    /// is at its bound, and with [`Error::DecisionTooLarge`] if `state`'s
    /// decision exceeds [`SessionLimits::max_decision_items`] or
    /// [`SessionLimits::max_decision_text_bytes`].
    pub fn begin_break(&mut self, session_id: impl Into<String>, state: BreakState) -> Result<()> {
        let session_id = session_id.into();
        let decision = &state.decision;
        let items = decision.snap.len().saturating_add(decision.restrict.len());
        if items > self.limits.max_decision_items {
            return Err(Error::DecisionTooLarge {
                what: "snap and restrict identifiers",
                max: self.limits.max_decision_items,
            });
        }
        let uri = match &decision.asset {
            crate::decision::AssetSource::Uri(u) | crate::decision::AssetSource::List(u) => u,
        };
        if decision.id.len().saturating_add(uri.len()) > self.limits.max_decision_text_bytes {
            return Err(Error::DecisionTooLarge {
                what: "id and asset uri bytes",
                max: self.limits.max_decision_text_bytes,
            });
        }
        match self.sessions.get(&session_id) {
            Some(existing) if !existing.state.is_resumed() => {
                return Err(Error::BreakAlreadyActive(session_id));
            }
            None if self.sessions.len() >= self.limits.max_sessions => {
                return Err(Error::SessionStoreFull {
                    max: self.limits.max_sessions,
                });
            }
            _ => {}
        }
        self.sessions.insert(
            session_id,
            Tracked {
                state,
                touched_us: self.now_us,
            },
        );
        Ok(())
    }

    /// Record the resumption point for `session_id`'s active break. Errors
    /// with [`Error::NoActiveBreak`] if there is no record for the session and
    /// with [`Error::BreakAlreadyResumed`] if its break was already resumed
    /// (the first resumption point is kept).
    pub fn resume(&mut self, session_id: &str, resumed_at: ConditionedSplicePoint) -> Result<()> {
        let tracked = self
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| Error::NoActiveBreak(session_id.into()))?;
        if tracked.state.is_resumed() {
            return Err(Error::BreakAlreadyResumed(session_id.into()));
        }
        tracked.state.resumed_at = Some(resumed_at);
        tracked.touched_us = self.now_us;
        Ok(())
    }

    /// The current break record for `session_id`, if any. A resumed record
    /// stays until [`Self::end`] evicts it, so a caller can still render the
    /// just-ended break's `EXT-X-DATERANGE` for one more playlist reload.
    pub fn get(&self, session_id: &str) -> Option<&BreakState> {
        self.sessions.get(session_id).map(|t| &t.state)
    }

    /// Evict `session_id`'s record entirely (session ended, or its break has
    /// aged out of the sliding window). Returns the evicted record, if any.
    pub fn end(&mut self, session_id: &str) -> Option<BreakState> {
        self.sessions.remove(session_id).map(|t| t.state)
    }

    /// Number of tracked sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether the store is empty.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::splice::condition_splice_point;
    use broadcast_common::clock33::Clock33;

    const TEST_LIMITS: SessionLimits = SessionLimits {
        max_sessions: 65_536,
        max_decision_items: 64,
        max_decision_text_bytes: 4096,
    };

    fn splice_point() -> ConditionedSplicePoint {
        condition_splice_point(
            Clock33::try_new(1_000).unwrap(),
            &[Clock33::try_new(1_000).unwrap()],
            core::time::Duration::ZERO,
        )
        .unwrap()
    }

    #[test]
    fn begin_get_resume_end_lifecycle() {
        let mut store = SessionStore::new(TEST_LIMITS);
        assert!(store.is_empty());

        let decision = AdBreakDecision::single_asset("b1", "https://x/a.m3u8");
        store
            .begin_break("s1", BreakState::new(decision.clone(), splice_point()))
            .unwrap();
        assert_eq!(store.len(), 1);
        assert!(!store.is_empty());
        assert!(!store.get("s1").unwrap().is_resumed());

        store.resume("s1", splice_point()).unwrap();
        assert!(store.get("s1").unwrap().is_resumed());

        let evicted = store.end("s1").unwrap();
        assert_eq!(evicted.decision, decision);
        assert!(store.is_empty());
    }

    #[test]
    fn cannot_begin_a_break_while_one_is_already_active() {
        let mut store = SessionStore::new(TEST_LIMITS);
        let decision = AdBreakDecision::single_asset("b1", "https://x/a.m3u8");
        store
            .begin_break("s1", BreakState::new(decision.clone(), splice_point()))
            .unwrap();

        let err = store
            .begin_break("s1", BreakState::new(decision, splice_point()))
            .unwrap_err();
        assert!(matches!(err, Error::BreakAlreadyActive(ref s) if s == "s1"));
    }

    #[test]
    fn begin_break_is_allowed_again_after_resume() {
        let mut store = SessionStore::new(TEST_LIMITS);
        let decision = AdBreakDecision::single_asset("b1", "https://x/a.m3u8");
        store
            .begin_break("s1", BreakState::new(decision.clone(), splice_point()))
            .unwrap();
        store.resume("s1", splice_point()).unwrap();

        // A second, later break for the same session is fine once resumed.
        store
            .begin_break("s1", BreakState::new(decision, splice_point()))
            .unwrap();
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn resume_without_an_active_break_errors() {
        let mut store = SessionStore::new(TEST_LIMITS);
        let err = store.resume("nope", splice_point()).unwrap_err();
        assert!(matches!(err, Error::NoActiveBreak(ref s) if s == "nope"));
    }

    #[test]
    fn resume_on_an_already_resumed_break_keeps_the_first_point() {
        let mut store = SessionStore::new(TEST_LIMITS);
        let decision = AdBreakDecision::single_asset("b1", "https://x/a.m3u8");
        store
            .begin_break("s1", BreakState::new(decision, splice_point()))
            .unwrap();
        let first = condition_splice_point(
            Clock33::try_new(2_000).unwrap(),
            &[Clock33::try_new(2_000).unwrap()],
            core::time::Duration::ZERO,
        )
        .unwrap();
        store.resume("s1", first).unwrap();
        let err = store.resume("s1", splice_point()).unwrap_err();
        assert!(matches!(err, Error::BreakAlreadyResumed(ref s) if s == "s1"));
        assert_eq!(store.get("s1").unwrap().resumed_at, Some(first));
    }

    #[test]
    fn the_store_is_bounded_and_existing_sessions_still_begin_breaks() {
        let mut store = SessionStore::new(SessionLimits {
            max_sessions: 2,
            ..TEST_LIMITS
        });
        let decision = AdBreakDecision::single_asset("b1", "https://x/a.m3u8");
        for id in ["a", "b"] {
            store
                .begin_break(id, BreakState::new(decision.clone(), splice_point()))
                .unwrap();
        }
        let err = store
            .begin_break("c", BreakState::new(decision.clone(), splice_point()))
            .unwrap_err();
        assert!(matches!(err, Error::SessionStoreFull { max: 2 }));
        store.resume("a", splice_point()).unwrap();
        store
            .begin_break("a", BreakState::new(decision, splice_point()))
            .unwrap();
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn expire_idle_drops_only_sessions_untouched_for_longer_than_the_ttl() {
        let mut store = SessionStore::new(TEST_LIMITS);
        let decision = AdBreakDecision::single_asset("b1", "https://x/a.m3u8");
        store.advance(Timestamp::from_micros(1_000));
        store
            .begin_break("old", BreakState::new(decision.clone(), splice_point()))
            .unwrap();
        store.advance(Timestamp::from_micros(5_000));
        store
            .begin_break("new", BreakState::new(decision, splice_point()))
            .unwrap();
        store.advance(Timestamp::from_micros(6_000));
        assert_eq!(store.expire_idle(Duration::from_micros(2_000)), 1);
        assert!(store.get("old").is_none());
        assert!(store.get("new").is_some());
        store.advance(Timestamp::from_micros(1));
        assert_eq!(
            store.expire_idle(Duration::from_micros(1_000)),
            0,
            "the clock never goes backwards"
        );
    }

    #[test]
    fn the_decision_size_limits_are_the_callers() {
        let mut store = SessionStore::new(SessionLimits {
            max_decision_items: 1,
            max_decision_text_bytes: 12,
            ..TEST_LIMITS
        });
        let mut snapped = AdBreakDecision::single_asset("b", "u");
        snapped.snap = alloc::vec![crate::SnapMode::Out, crate::SnapMode::In];
        assert!(matches!(
            store.begin_break("a", BreakState::new(snapped, splice_point())),
            Err(Error::DecisionTooLarge { max: 1, .. })
        ));
        let long = AdBreakDecision::single_asset("b", "https://x/a.m3u8");
        assert!(matches!(
            store.begin_break("a", BreakState::new(long, splice_point())),
            Err(Error::DecisionTooLarge { max: 12, .. })
        ));
        let fits = AdBreakDecision::single_asset("b", "https://x/a");
        assert!(
            store
                .begin_break("a", BreakState::new(fits, splice_point()))
                .is_ok()
        );
        assert!(store.is_empty() || store.len() == 1);
    }

    #[test]
    fn no_session_limits_default() {
        trait AmbiguousIfDefault<A> {
            fn some_item() {}
        }
        impl<T: ?Sized> AmbiguousIfDefault<()> for T {}
        impl<T: ?Sized + Default> AmbiguousIfDefault<u8> for T {}
        <SessionLimits as AmbiguousIfDefault<_>>::some_item();
        <SessionStore as AmbiguousIfDefault<_>>::some_item();
    }
}
