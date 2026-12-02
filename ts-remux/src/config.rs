//! Caller-supplied configuration: no library default for any number.

use alloc::vec::Vec;
use core::num::{NonZeroU64, NonZeroUsize};
use core::time::Duration;

use mpeg_ts::pid::Pid;

use crate::error::ConfigError;

/// Identifies one input. Chosen by the caller, stable for the remux lifetime.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct InputId(pub u16);

/// The output bit rate in bits per second.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Bitrate(NonZeroU64);

impl Bitrate {
    /// The largest rate the slot clock expresses: the 27 MHz system clock (ITU-T H.222.0
    /// clause 2.4.2.2, `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`) must tick at
    /// least once per 1504-bit packet at this rate.
    pub const MAX_BPS: u64 = crate::slot::MAX_BITRATE_BPS;

    /// A rate in bits per second; `None` for zero or above [`Self::MAX_BPS`].
    #[must_use]
    pub const fn bps(bits_per_second: u64) -> Option<Self> {
        if bits_per_second > Self::MAX_BPS {
            return None;
        }
        match NonZeroU64::new(bits_per_second) {
            Some(n) => Some(Self(n)),
            None => None,
        }
    }

    /// The rate in bits per second.
    #[must_use]
    pub const fn bits_per_second(self) -> u64 {
        self.0.get()
    }
}

/// How the output is released.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pacing {
    /// The output clock is the slot index; the caller's `now` is ignored and the stage emits as
    /// fast as its inputs allow (files).
    Free,
    /// Slot `k` is released when the caller's clock reaches `base + slot(k)` (live links).
    Live,
}

impl Pacing {
    /// Label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Live => "live",
        }
    }
}
broadcast_core::impl_spec_display!(Pacing);

/// What an input does when it offers more than the output carries. There is no default.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overflow {
    /// `feed` returns [`Error::QueueFull`](crate::Error::QueueFull) and nothing is lost.
    Backpressure,
    /// The arriving packet is dropped and reported; a PCR packet evicts the newest non-PCR packet.
    DropNewest,
    /// The input is removed and its programmes leave.
    DisconnectInput,
}

impl Overflow {
    /// Label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Backpressure => "backpressure",
            Self::DropNewest => "drop newest",
            Self::DisconnectInput => "disconnect input",
        }
    }
}
broadcast_core::impl_spec_display!(Overflow);

/// Which programmes of an input to take.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Selection {
    /// Every programme the input's PAT names.
    All,
    /// These input `program_number`s.
    Programmes(Vec<u16>),
}

impl Selection {
    pub(crate) fn takes(&self, program_number: u16) -> bool {
        match self {
            Self::All => true,
            Self::Programmes(list) => list.contains(&program_number),
        }
    }

    /// Label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::All => "all programmes",
            Self::Programmes(_) => "listed programmes",
        }
    }
}
broadcast_core::impl_spec_display!(Selection);

/// The output PIDs the allocator may hand out when an input PID cannot be kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PidAllocator {
    first: Pid,
    last: Pid,
}

impl PidAllocator {
    /// An inclusive range; it must lie wholly above the reserved SI PIDs and below the null PID.
    ///
    /// # Errors
    /// [`ConfigError::PidRange`] for an empty or reserved range.
    pub fn new(first: Pid, last: Pid) -> Result<Self, ConfigError> {
        if first.value() < crate::pidmap::FIRST_USER_PID
            || last.value() >= crate::pidmap::LAST_USER_PID
            || first.value() > last.value()
        {
            return Err(ConfigError::PidRange {
                first: first.value(),
                last: last.value(),
            });
        }
        Ok(Self { first, last })
    }

    pub(crate) const fn first(self) -> Pid {
        self.first
    }

    pub(crate) const fn last(self) -> Pid {
        self.last
    }
}

/// Every bound the caller states, built as a literal; there is no default for any of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RemuxLimits {
    /// Packets one input may have queued.
    pub max_queued_packets_per_input: NonZeroUsize,
    /// Lateness beyond which an input is reported overloaded; also the live-start headroom is
    /// half of it.
    pub max_displacement: Duration,
    /// How long a live output waits for `required` inputs to anchor.
    pub startup_wait: Duration,
    /// Input packets held while an input's PAT and PMTs resolve (0 drops them).
    pub pre_resolve_packets: usize,
    /// Packets in one [`Out::Packets`](crate::Out::Packets) burst.
    pub max_burst_packets: NonZeroUsize,
    /// Programmes in the output.
    pub max_programmes: NonZeroUsize,
    /// Distinct section keys each input's section gate keeps.
    pub si_gate_capacity: NonZeroUsize,
    /// Output TS packets of forwarded EIT, TDT and TOT sections waiting for a slot.
    pub max_si_queue_packets: NonZeroUsize,
    /// A PCR interval above this is reported (ETSI TS 101 154 states 100 ms); it is also the step
    /// above which an unflagged PCR jump is treated as a discontinuity.
    pub pcr_max_interval: Duration,
    /// Reports (damage and events) held for the caller to poll.
    pub max_pending_reports: NonZeroUsize,
    /// Distinct "reported once" keys (and unrouted PIDs) each input remembers, so a hostile
    /// stream cannot grow the set.
    pub max_report_keys: usize,
}

/// The output's identity and behaviour.
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct RemuxConfig {
    /// `transport_stream_id` of the output.
    pub transport_stream_id: u16,
    /// `original_network_id`; `None` copies the first input's.
    pub original_network_id: Option<u16>,
    /// The constant output rate.
    pub output_bitrate: Bitrate,
    /// How slots are released.
    pub pacing: Pacing,
    /// Where PIDs are allocated when an input PID cannot be kept.
    pub pid_alloc: PidAllocator,
    /// The input whose TDT and TOT are forwarded.
    pub time_source: Option<InputId>,
    /// The bounds.
    pub limits: RemuxLimits,
    /// Complete NIT sections to repeat (the remux builds none).
    pub nit: Vec<Vec<u8>>,
}

impl RemuxConfig {
    /// The required settings; the options are public fields.
    #[must_use]
    pub fn new(
        transport_stream_id: u16,
        output_bitrate: Bitrate,
        pacing: Pacing,
        pid_alloc: PidAllocator,
        limits: RemuxLimits,
    ) -> Self {
        Self {
            transport_stream_id,
            original_network_id: None,
            output_bitrate,
            pacing,
            pid_alloc,
            time_source: None,
            limits,
            nit: Vec::new(),
        }
    }
}

/// One input's behaviour.
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct InputConfig {
    /// Which programmes to take.
    pub select: Selection,
    /// What to do when the queue is full.
    pub overflow: Overflow,
    /// Whether the output waits for this input at start-up.
    pub required: bool,
    /// `(input program_number, output program_number)` pairs.
    pub programme_overrides: Vec<(u16, u16)>,
    /// `(input PID, output PID)` pairs.
    pub pid_overrides: Vec<(Pid, Pid)>,
}

impl InputConfig {
    /// A required input with no overrides.
    #[must_use]
    pub fn new(select: Selection, overflow: Overflow) -> Self {
        Self {
            select,
            overflow,
            required: true,
            programme_overrides: Vec::new(),
            pid_overrides: Vec::new(),
        }
    }
}
