//! What the stage emits: packets, damage and events.

use alloc::vec::Vec;
use core::time::Duration;

use broadcast_common::clock33::Clock27;
use broadcast_core::damage::Damage;
use mpeg_ts::pid::Pid;

use crate::InputId;

/// One output item.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    /// Whole 188-byte packets. Packet `k` is due at `first_slot + k * slot_ticks` on the 27 MHz
    /// clock (`slot_ticks` is the mean; the exact start of slot `n` is the rational
    /// `n * 1504 * 27e6 / bitrate`). A paced driver sends it at that time.
    Packets {
        /// The packets, a multiple of 188 bytes.
        bytes: Vec<u8>,
        /// Output time of packet 0, on the PCR clock.
        first_slot: Clock27,
        /// Mean ticks per slot.
        slot_ticks: u64,
    },
    /// A drop, limit or repair, typed.
    Damage(Damage),
    /// A state change.
    Event(Event),
}

impl Out {
    /// Label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Packets { .. } => "packets",
            Self::Damage(_) => "damage",
            Self::Event(_) => "event",
        }
    }
}
broadcast_core::impl_spec_display!(Out);

/// A regenerated table.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TableKind {
    /// Program association.
    Pat,
    /// Program map of one output programme.
    Pmt(u16),
    /// Conditional access.
    Cat,
    /// Service description, actual.
    Sdt,
}

impl TableKind {
    /// Label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Pat => "PAT",
            Self::Pmt(_) => "PMT",
            Self::Cat => "CAT",
            Self::Sdt => "SDT",
        }
    }
}
broadcast_core::impl_spec_display!(TableKind);

/// A state change worth telling the caller.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// The output started.
    Started,
    /// A programme joined the output.
    ProgrammeAdded {
        /// Its input.
        input: InputId,
        /// `program_number` on the input.
        input_programme: u16,
        /// `program_number` on the output.
        output_programme: u16,
    },
    /// A programme left the output.
    ProgrammeRemoved {
        /// Its input.
        input: InputId,
        /// `program_number` on the input.
        input_programme: u16,
        /// `program_number` it had on the output.
        output_programme: u16,
    },
    /// An input PID now maps to an output PID.
    PidMapped {
        /// The input.
        input: InputId,
        /// PID on the input.
        from: Pid,
        /// PID on the output.
        to: Pid,
    },
    /// An output PID was released.
    PidUnmapped {
        /// The input.
        input: InputId,
        /// PID on the input.
        from: Pid,
        /// PID it had on the output.
        to: Pid,
    },
    /// A regenerated table changed and was given this version.
    TableVersion {
        /// Which table.
        table: TableKind,
        /// Its new `version_number`.
        version: u8,
    },
    /// An input's timeline was anchored or re-anchored on the output clock.
    Anchored {
        /// The input.
        input: InputId,
        /// Whether this replaced an earlier anchor.
        reanchor: bool,
    },
    /// An input's packets wait longer than `max_displacement`.
    Overload {
        /// The input.
        input: InputId,
        /// How late its latest packet left.
        lateness: Duration,
    },
    /// Two PCRs of an output PID are further apart than `pcr_max_interval`.
    PcrIntervalExceeded {
        /// The output PID.
        pid: Pid,
        /// The spacing.
        interval: Duration,
    },
    /// An input was removed after it overflowed under the disconnect policy.
    InputDisconnected {
        /// The input.
        input: InputId,
    },
}

impl Event {
    /// Label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::ProgrammeAdded { .. } => "programme added",
            Self::ProgrammeRemoved { .. } => "programme removed",
            Self::PidMapped { .. } => "PID mapped",
            Self::PidUnmapped { .. } => "PID unmapped",
            Self::TableVersion { .. } => "table version",
            Self::Anchored { .. } => "anchored",
            Self::Overload { .. } => "overload",
            Self::PcrIntervalExceeded { .. } => "PCR interval exceeded",
            Self::InputDisconnected { .. } => "input disconnected",
        }
    }
}
broadcast_core::impl_spec_display!(Event);
