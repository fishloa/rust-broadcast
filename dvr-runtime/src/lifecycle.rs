//! What a recorder's life decides, as typed events a host maps to its own
//! logs and counters: the fail-closed rule after a recorder fault, how each
//! [`FsError`] class is treated, the handover between two runs of one archive
//! and the release of an archive no program records any more.
//!
//! The host holds the task wiring and the numbers; the decisions are here.

use std::path::PathBuf;
use std::time::Duration;

use crate::fs::{ArchiveMismatch, FloorRepair, FsError, Handover, RecorderSlot};
use crate::{ArchiveName, WriterEvent};

/// Why a flush was attempted, for [`LifecycleEvent::FlushIncomplete`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlushCause {
    /// The program's recorder was finished for good.
    Finish,
    /// The program's archive was moved to another.
    Move,
}

impl FlushCause {
    /// The cause's label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Finish => "finish",
            Self::Move => "move",
        }
    }
}

broadcast_core::impl_spec_display!(FlushCause);

/// Something that happened to a recorder, for the host to log or count.
#[derive(Debug)]
#[non_exhaustive]
pub enum LifecycleEvent {
    /// The recorder took the archive directory and started recording.
    Started,
    /// A decision of the archive writer.
    Writer(WriterEvent),
    /// Another recorder holds the archive directory; the slot waits.
    ArchiveLocked {
        /// The held lock file.
        lock: PathBuf,
        /// How long until the next attempt, on the caller's clock.
        retry_in: Option<Duration>,
    },
    /// A programme change could not be acted on; the next poll retries.
    ProgrammeRetry {
        /// What stopped it.
        error: FsError,
    },
    /// The recorder could not be created: recording is over for this slot.
    CreationFailed {
        /// What stopped it.
        error: FsError,
    },
    /// A poll failed; the segment is retried on the next poll.
    PollFailed {
        /// What stopped it.
        error: FsError,
    },
    /// A poll panicked: the recorder is dropped rather than write through
    /// half-updated state.
    Panicked,
    /// The final flush panicked: the archive is released as it stands.
    FinalFlushPanicked,
    /// A flush left segments unarchived or the open period unclosed.
    FlushIncomplete {
        /// The archive that was being flushed.
        archive: ArchiveName,
        /// Segments dropped unarchived.
        lost: u64,
        /// What stopped the flush, if an error did.
        error: Option<FsError>,
        /// Why the flush was attempted.
        cause: FlushCause,
    },
    /// A predecessor's directory lock passed to this slot.
    HandedOver {
        /// The archive handed over.
        archive: ArchiveName,
    },
    /// A handover of another archive was offered to the slot and refused.
    HandoverRefused {
        /// The mismatch.
        error: ArchiveMismatch,
    },
    /// An archive nobody records was brought within its retention limits and
    /// released.
    Retired {
        /// The archive released.
        archive: ArchiveName,
        /// Periods evicted.
        evicted: usize,
    },
    /// An archive nobody records could not be pruned; it is released as it
    /// stands.
    RetireFailed {
        /// The archive released.
        archive: ArchiveName,
        /// What stopped the pruning.
        error: FsError,
    },
    /// The newest period's playlist was damaged, so the archive's sequence
    /// floor was rebuilt from what survives and the route restarts above it.
    /// The damaged playlist is left as it is.
    FloorRepaired {
        /// The archive whose floor was rebuilt.
        archive: ArchiveName,
        /// What was damaged and how the floor was bounded.
        repair: FloorRepair,
    },
}

impl LifecycleEvent {
    /// The event's label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Writer(_) => "writer",
            Self::ArchiveLocked { .. } => "archive-locked",
            Self::ProgrammeRetry { .. } => "programme-retry",
            Self::CreationFailed { .. } => "creation-failed",
            Self::PollFailed { .. } => "poll-failed",
            Self::Panicked => "panicked",
            Self::FinalFlushPanicked => "final-flush-panicked",
            Self::FlushIncomplete { .. } => "flush-incomplete",
            Self::HandedOver { .. } => "handed-over",
            Self::HandoverRefused { .. } => "handover-refused",
            Self::Retired { .. } => "retired",
            Self::RetireFailed { .. } => "retire-failed",
            Self::FloorRepaired { .. } => "floor-repaired",
        }
    }
}

broadcast_core::impl_spec_display!(LifecycleEvent);

/// Whether a recorder carries on after a poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    /// Keep the slot and poll it again.
    Continue,
    /// Recording is over for this slot for good: drop it and stop feeding it.
    Stop,
}

impl Verdict {
    /// The verdict's label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Stop => "stop",
        }
    }
}

broadcast_core::impl_spec_display!(Verdict);

/// What one guarded poll decided.
#[derive(Debug)]
#[non_exhaustive]
pub struct PollReport {
    /// What happened, in order.
    pub events: Vec<LifecycleEvent>,
    /// Whether the slot carries on.
    pub verdict: Verdict,
}

/// What a guarded final flush left.
#[derive(Debug)]
#[non_exhaustive]
pub struct FinishReport {
    /// What the slot left (its directory lock for a successor of the same
    /// archive); `None` when the flush panicked.
    pub handover: Option<Handover>,
    /// What happened, in order.
    pub events: Vec<LifecycleEvent>,
}

impl RecorderSlot {
    /// One poll under the fail-closed rule: a panic in the poll (or in
    /// `before`, which runs first inside the same guard) drops no state the
    /// caller can reuse, so the verdict is [`Verdict::Stop`]; a recorder that
    /// cannot be created stops too; a locked directory, a failed programme
    /// roll and any other failed poll leave the slot to try again. Blocking.
    pub fn poll_guarded(
        &mut self,
        now: broadcast_core::stage::Instant,
        now_wall: Option<jiff::Timestamp>,
        before: impl FnOnce(),
    ) -> PollReport {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let was_started = self.is_started();
        let mut events = Vec::new();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            before();
            let result = self.poll(now, now_wall);
            while let Some(event) = self.poll_event() {
                events.push(LifecycleEvent::Writer(event));
            }
            result
        }));
        let Ok(result) = outcome else {
            events.push(LifecycleEvent::Panicked);
            return PollReport {
                events,
                verdict: Verdict::Stop,
            };
        };
        if !was_started && self.is_started() {
            events.push(LifecycleEvent::Started);
        }
        let verdict = match result {
            Ok(()) => Verdict::Continue,
            Err(FsError::Locked { path }) => {
                let retry_in = self
                    .retry_at()
                    .map(|retry_at| retry_at.saturating_duration_since(now));
                events.push(LifecycleEvent::ArchiveLocked {
                    lock: path,
                    retry_in,
                });
                Verdict::Continue
            }
            Err(error @ FsError::Programme { .. }) => {
                events.push(LifecycleEvent::ProgrammeRetry { error });
                Verdict::Continue
            }
            Err(error) if self.is_failed() => {
                events.push(LifecycleEvent::CreationFailed { error });
                Verdict::Stop
            }
            Err(error) => {
                events.push(LifecycleEvent::PollFailed { error });
                Verdict::Continue
            }
        };
        PollReport { events, verdict }
    }

    /// [`Self::finish`] under the fail-closed rule: a panic in the final
    /// flush releases nothing and reports [`LifecycleEvent::FinalFlushPanicked`];
    /// a flush that leaves segments unarchived reports
    /// [`LifecycleEvent::FlushIncomplete`]. Blocking.
    #[must_use]
    pub fn finish_guarded(
        self,
        attempts: u8,
        now: broadcast_core::stage::Instant,
        now_wall: Option<jiff::Timestamp>,
    ) -> FinishReport {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let finished = catch_unwind(AssertUnwindSafe(|| self.finish(attempts, now, now_wall)));
        match finished {
            Ok(mut handover) => {
                let events = handover
                    .loss_event(FlushCause::Finish)
                    .into_iter()
                    .collect();
                FinishReport {
                    handover: Some(handover),
                    events,
                }
            }
            Err(_) => FinishReport {
                handover: None,
                events: vec![LifecycleEvent::FinalFlushPanicked],
            },
        }
    }

    /// Offer a predecessor's `handover` to this slot: it takes the directory
    /// lock over when both record the same archive, otherwise the handover is
    /// returned for the caller to [`Handover::retire_event`] (after letting
    /// go of whatever guards this slot).
    ///
    /// # Errors
    ///
    /// The `handover` itself, boxed, when it records another archive.
    pub fn adopt(&mut self, handover: Handover) -> Result<LifecycleEvent, Box<Handover>> {
        if handover.archive() != self.archive() {
            return Err(Box::new(handover));
        }
        let archive = handover.archive().clone();
        Ok(match self.take_over(handover) {
            Ok(()) => LifecycleEvent::HandedOver { archive },
            Err(error) => LifecycleEvent::HandoverRefused { error },
        })
    }
}

impl Handover {
    /// The report of an incomplete flush, `None` when every segment was
    /// archived and the period closed. The error moves into the event, so
    /// call this once, when the flush ends.
    pub fn loss_event(&mut self, cause: FlushCause) -> Option<LifecycleEvent> {
        if self.is_clean() {
            return None;
        }
        Some(LifecycleEvent::FlushIncomplete {
            archive: self.archive().clone(),
            lost: self.lost(),
            error: self.take_error(),
            cause,
        })
    }

    /// [`Self::retire`] as an event. Blocking.
    #[must_use]
    pub fn retire_event(self) -> LifecycleEvent {
        let archive = self.archive().clone();
        match self.retire() {
            Ok(evicted) => LifecycleEvent::Retired {
                archive,
                evicted: evicted.len(),
            },
            Err(error) => LifecycleEvent::RetireFailed { archive, error },
        }
    }
}

/// The periods an archive nobody records lost to its retention limits, or
/// why it could not be pruned; `None` when a recorder holds it (that
/// recorder's own retention applies). Blocking.
#[must_use]
pub fn prune_unrecorded(
    root: &std::path::Path,
    name: &ArchiveName,
    config: crate::ArchiveConfig,
) -> Option<LifecycleEvent> {
    match crate::fs::enforce_retention(root, name, config) {
        Ok(evicted) => Some(LifecycleEvent::Retired {
            archive: name.clone(),
            evicted: evicted.len(),
        }),
        Err(FsError::Locked { .. }) => None,
        Err(error) => Some(LifecycleEvent::RetireFailed {
            archive: name.clone(),
            error,
        }),
    }
}
