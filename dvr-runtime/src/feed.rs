//! What the ingest side tells a recorder without waiting for it: fMP4 init
//! changes and the TS bytes that carry the EIT programme boundaries.
//!
//! A [`RecorderFeed`] is a cheap shared handle. Its methods take one short
//! internal lock and never do I/O, so a host can call them from an async
//! ingest task while the recorder itself is busy writing on a blocking pool.
//! The recorder takes what was fed at the start of its next poll, and the
//! programme roll a transition causes runs there, never on the caller of
//! [`RecorderFeed::feed_ts`].

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use dvb_si::epg::{PresentEvent, PresentEventChange, PresentEventTracker};
use media_plane::ids::SegmentSeq;

use crate::writer::InitGeneration;

/// One service's EIT present/following tracker plus the newest programme
/// change the recorder has not taken yet.
///
/// A later change replaces one not yet taken: the recorder rolls at most once
/// per poll, to the programme present at that poll.
#[derive(Debug)]
pub struct ProgrammeLatch {
    tracker: PresentEventTracker,
    pending: Option<PresentEventChange>,
}

impl ProgrammeLatch {
    /// Track the EIT present event of `service`.
    #[must_use]
    pub fn new(service: crate::ProgrammeService) -> Self {
        Self {
            tracker: PresentEventTracker::new(
                service.service_id,
                service.section_gate_capacity,
                service.resync,
            ),
            pending: None,
        }
    }

    /// Feed raw MPEG-2 TS bytes; a detected change replaces any change not
    /// yet taken.
    pub fn feed_ts(&mut self, ts: &[u8]) {
        self.tracker.feed_ts(ts);
        while let Some(change) = self.tracker.poll_change() {
            self.pending = Some(change);
        }
    }

    /// The newest change not yet taken.
    pub fn take(&mut self) -> Option<PresentEventChange> {
        self.pending.take()
    }

    /// Whether a change is waiting to be taken.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// The present event the tracker knows now.
    #[must_use]
    pub fn current(&self) -> Option<&PresentEvent> {
        self.tracker.current()
    }
}

#[derive(Debug, Default)]
struct FeedState {
    inits: Vec<InitGeneration>,
    history: Vec<InitGeneration>,
    current_init: Option<Bytes>,
    latch: Option<ProgrammeLatch>,
    closed: bool,
}

/// What one recorder takes from its feed at the start of a poll.
#[cfg(feature = "fs")]
#[derive(Debug, Default)]
pub(crate) struct Taken {
    pub(crate) inits: Vec<InitGeneration>,
    pub(crate) current_init: Option<Bytes>,
    pub(crate) change: Option<PresentEventChange>,
}

/// The ingest side's handle on one recorder; see [the module docs](self).
///
/// Clones share one state. The internal lock is a leaf: no method takes any
/// other lock while holding it, and none does I/O.
#[derive(Debug, Clone, Default)]
pub struct RecorderFeed {
    state: Arc<Mutex<FeedState>>,
}

impl RecorderFeed {
    /// A feed that tracks the EIT programme of `programme_service`, if any.
    #[must_use]
    pub fn new(programme_service: Option<crate::ProgrammeService>) -> Self {
        Self {
            state: Arc::new(Mutex::new(FeedState {
                latch: programme_service.map(ProgrammeLatch::new),
                ..FeedState::default()
            })),
        }
    }

    /// Queue an fMP4 init that applies from segment `first_seq` on. The same
    /// bytes as the current init are ignored. The first init ever fed covers
    /// every segment closed before it too (from sequence `0`), because an
    /// fMP4 segment cannot be archived without one.
    pub fn on_init(&self, first_seq: SegmentSeq, init: Bytes) {
        let mut state = self.lock();
        if state.closed || state.current_init.as_ref() == Some(&init) {
            return;
        }
        let first_seq = if state.current_init.is_none() {
            SegmentSeq::new(0)
        } else {
            first_seq
        };
        state.current_init = Some(init.clone());
        let generation = InitGeneration::new(first_seq, init);
        state.history.push(generation.clone());
        state.inits.push(generation);
    }

    /// Feed raw MPEG-2 TS bytes for EIT programme tracking. A no-op when the
    /// feed tracks no service. Never blocks on the recorder and never drops
    /// bytes.
    pub fn feed_ts(&self, ts: &[u8]) {
        let mut state = self.lock();
        if state.closed {
            return;
        }
        if let Some(latch) = state.latch.as_mut() {
            latch.feed_ts(ts);
        }
    }

    /// Stop accepting input (recording stopped for good) and drop what is
    /// queued.
    pub fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.inits.clear();
        state.history.clear();
        state.latch = None;
    }

    /// How many init generations wait for the recorder.
    #[must_use]
    pub fn queued_inits(&self) -> usize {
        self.lock().inits.len()
    }

    /// The newest init fed.
    #[must_use]
    pub fn current_init(&self) -> Option<Bytes> {
        self.lock().current_init.clone()
    }

    /// The present event the tracker knows now.
    #[must_use]
    pub fn programme(&self) -> Option<PresentEvent> {
        self.lock()
            .latch
            .as_ref()
            .and_then(|l| l.current().cloned())
    }

    /// Whether an init or a programme change waits for the recorder.
    #[must_use]
    pub fn has_input(&self) -> bool {
        let state = self.lock();
        !state.inits.is_empty() || state.latch.as_ref().is_some_and(ProgrammeLatch::is_pending)
    }

    /// Forget the init generations no segment from `base` on can need: every
    /// one older than the generation in force at `base`. What stays is bounded
    /// by the segments the Trunk still holds.
    #[cfg(feature = "fs")]
    pub(crate) fn prune_history(&self, base: SegmentSeq) {
        let mut state = self.lock();
        let in_force = state
            .history
            .iter()
            .rposition(|generation| generation.first_seq <= base)
            .unwrap_or(0);
        state.history.drain(..in_force);
    }

    /// Every retained init generation, and drop the queue they duplicate, for
    /// a recorder that starts on this feed after another consumed it.
    #[cfg(feature = "fs")]
    pub(crate) fn take_history(&self) -> Vec<InitGeneration> {
        let mut state = self.lock();
        state.inits.clear();
        state.history.clone()
    }

    #[cfg(feature = "fs")]
    pub(crate) fn take(&self) -> Taken {
        let mut state = self.lock();
        Taken {
            inits: std::mem::take(&mut state.inits),
            current_init: state.current_init.clone(),
            change: state.latch.as_mut().and_then(ProgrammeLatch::take),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FeedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
