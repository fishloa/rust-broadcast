//! Typed errors: a bad configuration, or a feed the stage cannot take.

use mpeg_ts::pid::Pid;

use crate::InputId;

/// A rejected configuration.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// The output bitrate cannot carry one packet per 27 MHz tick budget.
    #[error("output bitrate {0} bit/s is outside what the slot clock can express")]
    Bitrate(u64),
    /// The allocation range is empty or reaches into the reserved PID space.
    #[error("PID allocation range {first:#06x}..={last:#06x} is empty or reserved")]
    #[non_exhaustive]
    PidRange {
        /// First PID of the range.
        first: u16,
        /// Last PID of the range.
        last: u16,
    },
    /// An input id was added twice.
    #[error("input {0:?} is already present")]
    DuplicateInput(InputId),
    /// A caller PID override targets a reserved PID, or two overrides target one PID.
    #[error("PID override target {0:?} is reserved or used twice")]
    PidOverrideConflict(Pid),
    /// A caller programme override repeats an output `program_number` or uses 0.
    #[error("programme override target {0} is reserved or used twice")]
    ProgrammeOverrideConflict(u16),
    /// A caller-supplied NIT section was refused by the section scheduler.
    #[error("NIT section {index} was refused: {reason}")]
    #[non_exhaustive]
    NitSection {
        /// Index into the supplied list.
        index: usize,
        /// The scheduler's reason.
        reason: &'static str,
    },
    /// `max_programmes` exceeds what one PAT section can name.
    #[error("max_programmes {0} does not fit one PAT section")]
    Programmes(usize),
    /// `pre_resolve_packets` exceeds the per-input queue, so a replay could not fit.
    #[error("pre_resolve_packets {0} exceeds max_queued_packets_per_input")]
    PreResolve(usize),
    /// The nominated time source is not an input of this remux.
    #[error("time source {0:?} is not an input")]
    TimeSource(InputId),
}

/// A feed the stage refused. Nothing is consumed when one is returned.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The byte count is not a whole number of 188-byte packets.
    #[error("input {0:?}: {1} bytes is not a whole number of 188-byte packets")]
    UnalignedInput(InputId, usize),
    /// No such input.
    #[error("input {0:?} is not present")]
    UnknownInput(InputId),
    /// The input's queue cannot take the batch and its policy is backpressure.
    #[error("input {0:?}: the queue is full")]
    QueueFull(InputId),
    /// The batch is larger than the whole queue, so it can never be accepted.
    #[error("input {0:?}: a batch of {1} packets exceeds the queue bound")]
    BatchExceedsQueue(InputId, usize),
    /// The input was finished and takes no more data.
    #[error("input {0:?} is finished")]
    InputFinished(InputId),
}
