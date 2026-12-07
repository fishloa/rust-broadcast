//! Caller-supplied configuration: no library default for any number.

use alloc::vec::Vec;
use core::num::{NonZeroU64, NonZeroUsize};
use core::time::Duration;

use mpeg_ts::pid::Pid;

use crate::error::ConfigError;

/// Identifies one input. Chosen by the caller, stable for the remux lifetime.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct InputId(u16);

impl InputId {
    /// Identify one input. The caller chooses the number and keeps it stable.
    #[must_use]
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    /// The caller-chosen number.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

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

/// Every bound the remux works within, built from a [`broadcast_core::Profile`] preset
/// ([`RemuxLimits::for_profile`]) and its `with_*` setters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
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
    /// The output section scheduler's bounds (the PAT, PMT, CAT, SDT and
    /// forwarded SI it repeats).
    pub si_mux: dvb_si::mux::SiMuxLimits,
    /// The deployment class these bounds were built for. The input SI
    /// demultiplexers start from this profile's preset, so a bound that type
    /// gains later takes this profile's value.
    pub profile: broadcast_core::Profile,
}

impl RemuxLimits {
    /// The [`broadcast_core::Profile`] preset; replace any field with its
    /// `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_queued_packets_per_input: profile.select(
                REMUX_MAX_QUEUED_PACKETS_PER_INPUT_EMBEDDED,
                REMUX_MAX_QUEUED_PACKETS_PER_INPUT_DEVICE,
                REMUX_MAX_QUEUED_PACKETS_PER_INPUT_SERVER,
                REMUX_MAX_QUEUED_PACKETS_PER_INPUT_HEADEND,
            ),
            max_displacement: profile.select(
                REMUX_MAX_DISPLACEMENT_EMBEDDED,
                REMUX_MAX_DISPLACEMENT_DEVICE,
                REMUX_MAX_DISPLACEMENT_SERVER,
                REMUX_MAX_DISPLACEMENT_HEADEND,
            ),
            startup_wait: profile.select(
                REMUX_STARTUP_WAIT_EMBEDDED,
                REMUX_STARTUP_WAIT_DEVICE,
                REMUX_STARTUP_WAIT_SERVER,
                REMUX_STARTUP_WAIT_HEADEND,
            ),
            pre_resolve_packets: profile.select(
                REMUX_PRE_RESOLVE_PACKETS_EMBEDDED,
                REMUX_PRE_RESOLVE_PACKETS_DEVICE,
                REMUX_PRE_RESOLVE_PACKETS_SERVER,
                REMUX_PRE_RESOLVE_PACKETS_HEADEND,
            ),
            max_burst_packets: profile.select(
                REMUX_MAX_BURST_PACKETS_EMBEDDED,
                REMUX_MAX_BURST_PACKETS_DEVICE,
                REMUX_MAX_BURST_PACKETS_SERVER,
                REMUX_MAX_BURST_PACKETS_HEADEND,
            ),
            max_programmes: profile.select(
                REMUX_MAX_PROGRAMMES_EMBEDDED,
                REMUX_MAX_PROGRAMMES_DEVICE,
                REMUX_MAX_PROGRAMMES_SERVER,
                REMUX_MAX_PROGRAMMES_HEADEND,
            ),
            si_gate_capacity: profile.select(
                REMUX_SI_GATE_CAPACITY_EMBEDDED,
                REMUX_SI_GATE_CAPACITY_DEVICE,
                REMUX_SI_GATE_CAPACITY_SERVER,
                REMUX_SI_GATE_CAPACITY_HEADEND,
            ),
            max_si_queue_packets: profile.select(
                REMUX_MAX_SI_QUEUE_PACKETS_EMBEDDED,
                REMUX_MAX_SI_QUEUE_PACKETS_DEVICE,
                REMUX_MAX_SI_QUEUE_PACKETS_SERVER,
                REMUX_MAX_SI_QUEUE_PACKETS_HEADEND,
            ),
            pcr_max_interval: profile.select(
                REMUX_PCR_MAX_INTERVAL_EMBEDDED,
                REMUX_PCR_MAX_INTERVAL_DEVICE,
                REMUX_PCR_MAX_INTERVAL_SERVER,
                REMUX_PCR_MAX_INTERVAL_HEADEND,
            ),
            max_pending_reports: profile.select(
                REMUX_MAX_PENDING_REPORTS_EMBEDDED,
                REMUX_MAX_PENDING_REPORTS_DEVICE,
                REMUX_MAX_PENDING_REPORTS_SERVER,
                REMUX_MAX_PENDING_REPORTS_HEADEND,
            ),
            max_report_keys: profile.select(
                REMUX_MAX_REPORT_KEYS_EMBEDDED,
                REMUX_MAX_REPORT_KEYS_DEVICE,
                REMUX_MAX_REPORT_KEYS_SERVER,
                REMUX_MAX_REPORT_KEYS_HEADEND,
            ),
            si_mux: dvb_si::mux::SiMuxLimits::for_profile(profile)
                .with_max_rejected(REMUX_SIMUX_REJECTIONS_KEPT),
            profile,
        }
    }
    /// Replace `max_queued_packets_per_input`.
    #[must_use]
    pub const fn with_max_queued_packets_per_input(mut self, value: NonZeroUsize) -> Self {
        self.max_queued_packets_per_input = value;
        self
    }

    /// Replace `max_displacement`.
    #[must_use]
    pub const fn with_max_displacement(mut self, value: Duration) -> Self {
        self.max_displacement = value;
        self
    }

    /// Replace `startup_wait`.
    #[must_use]
    pub const fn with_startup_wait(mut self, value: Duration) -> Self {
        self.startup_wait = value;
        self
    }

    /// Replace `pre_resolve_packets`.
    #[must_use]
    pub const fn with_pre_resolve_packets(mut self, value: usize) -> Self {
        self.pre_resolve_packets = value;
        self
    }

    /// Replace `max_burst_packets`.
    #[must_use]
    pub const fn with_max_burst_packets(mut self, value: NonZeroUsize) -> Self {
        self.max_burst_packets = value;
        self
    }

    /// Replace `max_programmes`.
    #[must_use]
    pub const fn with_max_programmes(mut self, value: NonZeroUsize) -> Self {
        self.max_programmes = value;
        self
    }

    /// Replace `si_gate_capacity`.
    #[must_use]
    pub const fn with_si_gate_capacity(mut self, value: NonZeroUsize) -> Self {
        self.si_gate_capacity = value;
        self
    }

    /// Replace `max_si_queue_packets`.
    #[must_use]
    pub const fn with_max_si_queue_packets(mut self, value: NonZeroUsize) -> Self {
        self.max_si_queue_packets = value;
        self
    }

    /// Replace `pcr_max_interval`.
    #[must_use]
    pub const fn with_pcr_max_interval(mut self, value: Duration) -> Self {
        self.pcr_max_interval = value;
        self
    }

    /// Replace `max_pending_reports`.
    #[must_use]
    pub const fn with_max_pending_reports(mut self, value: NonZeroUsize) -> Self {
        self.max_pending_reports = value;
        self
    }

    /// Replace `max_report_keys`.
    #[must_use]
    pub const fn with_max_report_keys(mut self, value: usize) -> Self {
        self.max_report_keys = value;
        self
    }
    /// Replace `profile`.
    #[must_use]
    pub const fn with_profile(mut self, value: broadcast_core::Profile) -> Self {
        self.profile = value;
        self
    }
    /// Replace `si_mux`.
    #[must_use]
    pub const fn with_si_mux(mut self, value: dvb_si::mux::SiMuxLimits) -> Self {
        self.si_mux = value;
        self
    }
}

/// Every profile: one refused section remembered; the remux only ever registers its own
/// handful of tables, so the scheduler never refuses one in practice.
const REMUX_SIMUX_REJECTIONS_KEPT: NonZeroUsize = NonZeroUsize::MIN;

/// Embedded: 512 packets cover one 32 Mbit/s program for about 24 ms (512 x 188 x 8 bits / 32 Mbit/s) on a small device; Provisional until measured (#4834): a TS remux run would exercise it.
const REMUX_MAX_QUEUED_PACKETS_PER_INPUT_EMBEDDED: NonZeroUsize =
    crate::preset_units::non_zero(512);
/// Device: 4096 packets cover a 300 Mbit/s service for about 21 ms (4096 x 188 x 8 bits / 300 Mbit/s) of network jitter.
const REMUX_MAX_QUEUED_PACKETS_PER_INPUT_DEVICE: NonZeroUsize = crate::preset_units::non_zero(4096);
/// Server: 16 384 packets cover the CLI's 300 Mbit/s input for about 82 ms (16 384 x 188 x 8 bits / 300 Mbit/s), the production server value.
const REMUX_MAX_QUEUED_PACKETS_PER_INPUT_SERVER: NonZeroUsize =
    crate::preset_units::non_zero(16_384);
/// Headend: 65 536 packets keep a full-rate multiplex input across a scheduler stall
const REMUX_MAX_QUEUED_PACKETS_PER_INPUT_HEADEND: NonZeroUsize =
    crate::preset_units::non_zero(65_536);
/// Embedded: 100 ms bounds a small device's input queue and halves to 50 ms of live-start headroom; No run-time cost: a timing or retry count.
const REMUX_MAX_DISPLACEMENT_EMBEDDED: Duration = Duration::from_millis(100);
/// Device: 150 ms tolerates a home gateway's burst while keeping live join responsive
const REMUX_MAX_DISPLACEMENT_DEVICE: Duration = Duration::from_millis(150);
/// Server: 200 ms is the CLI's production overload threshold and gives 100 ms of live-start headroom
const REMUX_MAX_DISPLACEMENT_SERVER: Duration = Duration::from_millis(200);
/// Headend: 200 ms stays the production threshold when several inputs compete for the same slots
const REMUX_MAX_DISPLACEMENT_HEADEND: Duration = Duration::from_millis(200);
/// Embedded: 1 s lets one local input anchor before a small player starts; No run-time cost: a timing or retry count.
const REMUX_STARTUP_WAIT_EMBEDDED: Duration = Duration::from_secs(1);
/// Device: 5 s covers a usual tuner lock on a handheld
const REMUX_STARTUP_WAIT_DEVICE: Duration = Duration::from_secs(5);
/// Server: 10 s waits through a network source restart without stalling the origin
const REMUX_STARTUP_WAIT_SERVER: Duration = Duration::from_secs(10);
/// Headend: 10 s matches the production live-start window across all inputs
const REMUX_STARTUP_WAIT_HEADEND: Duration = Duration::from_secs(10);
/// Embedded: 512 packets are a few PAT/PMT cycles for one program; Provisional until measured (#4834): a TS remux run would exercise it.
const REMUX_PRE_RESOLVE_PACKETS_EMBEDDED: usize = 512;
/// Device: 4096 packets survive a tuner's first programme-map burst
const REMUX_PRE_RESOLVE_PACKETS_DEVICE: usize = 4096;
/// Server: 16 384 packets cover the CLI's PAT/PMT resolution window at 300 Mbit/s
const REMUX_PRE_RESOLVE_PACKETS_SERVER: usize = 16_384;
/// Headend: 65 536 packets keep a whole multiplex resolvable before the first output slot
const REMUX_PRE_RESOLVE_PACKETS_HEADEND: usize = 65_536;
/// Embedded: 64 packets are one poll's output for a low-rate device; Provisional until measured (#4834): a TS remux run would exercise it.
const REMUX_MAX_BURST_PACKETS_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(64);
/// Device: 256 packets amortise a player's downstream write without a long hold
const REMUX_MAX_BURST_PACKETS_DEVICE: NonZeroUsize = crate::preset_units::non_zero(256);
/// Server: 512 packets are the CLI's production burst size
const REMUX_MAX_BURST_PACKETS_SERVER: NonZeroUsize = crate::preset_units::non_zero(512);
/// Headend: 1024 packets let a full-rate multiplex hand off a scheduler window at once
const REMUX_MAX_BURST_PACKETS_HEADEND: NonZeroUsize = crate::preset_units::non_zero(1024);
/// Embedded: one programme is the embedded role; Provisional until measured (#4834): a TS remux run would exercise it.
const REMUX_MAX_PROGRAMMES_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(1);
/// Device: 8 programmes cover a handheld's favourite channel set
const REMUX_MAX_PROGRAMMES_DEVICE: NonZeroUsize = crate::preset_units::non_zero(8);
/// Server: 64 programmes cover the CLI's production MPTS
const REMUX_MAX_PROGRAMMES_SERVER: NonZeroUsize = crate::preset_units::non_zero(64);
/// Headend: 512 programmes leave room for a whole multiplex plus its data services
const REMUX_MAX_PROGRAMMES_HEADEND: NonZeroUsize = crate::preset_units::non_zero(512);
/// Embedded: 256 keys hold one programme's PSI/SI tables; Provisional until measured (#4834): a TS remux run would exercise it.
const REMUX_SI_GATE_CAPACITY_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(256);
/// Device: 1024 keys cover one service plus its EIT schedule tables
const REMUX_SI_GATE_CAPACITY_DEVICE: NonZeroUsize = crate::preset_units::non_zero(1024);
/// Server: 4096 keys cover the CLI's production input across several programmes
const REMUX_SI_GATE_CAPACITY_SERVER: NonZeroUsize = crate::preset_units::non_zero(4096);
/// Headend: 65 536 keys hold the production whole-multiplex gate
const REMUX_SI_GATE_CAPACITY_HEADEND: NonZeroUsize = crate::preset_units::non_zero(65_536);
/// Embedded: 256 packets are a few SI sections ahead of one programme's slots; Provisional until measured (#4834): a TS remux run would exercise it.
const REMUX_MAX_SI_QUEUE_PACKETS_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(256);
/// Device: 1024 packets survive one SI carousel on a handheld
const REMUX_MAX_SI_QUEUE_PACKETS_DEVICE: NonZeroUsize = crate::preset_units::non_zero(1024);
/// Server: 8192 packets are the CLI's production forwarded-SI queue
const REMUX_MAX_SI_QUEUE_PACKETS_SERVER: NonZeroUsize = crate::preset_units::non_zero(8192);
/// Headend: 16 384 packets hold a multiplex's EIT and TDT burst between slots
const REMUX_MAX_SI_QUEUE_PACKETS_HEADEND: NonZeroUsize = crate::preset_units::non_zero(16_384);
/// Embedded: TS 101 154 §4.1.5 fixes 100 ms for every role; No run-time cost: a timing or retry count.
const REMUX_PCR_MAX_INTERVAL_EMBEDDED: Duration = Duration::from_millis(100);
/// Device: TS 101 154 §4.1.5 fixes 100 ms, independent of playback buffering
const REMUX_PCR_MAX_INTERVAL_DEVICE: Duration = Duration::from_millis(100);
/// Server: TS 101 154 §4.1.5 fixes 100 ms, the CLI's production PCR finding threshold
const REMUX_PCR_MAX_INTERVAL_SERVER: Duration = Duration::from_millis(100);
/// Headend: TS 101 154 §4.1.5 fixes 100 ms, also the step threshold for unflagged PCR jumps
const REMUX_PCR_MAX_INTERVAL_HEADEND: Duration = Duration::from_millis(100);
/// Embedded: 256 reports fit one programme's damage stream between polls; Provisional until measured (#4834): a TS remux run would exercise it.
const REMUX_MAX_PENDING_REPORTS_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(256);
/// Device: 1024 reports cover a short host stall on a handheld
const REMUX_MAX_PENDING_REPORTS_DEVICE: NonZeroUsize = crate::preset_units::non_zero(1024);
/// Server: 4096 reports are the CLI's production queue between two polls
const REMUX_MAX_PENDING_REPORTS_SERVER: NonZeroUsize = crate::preset_units::non_zero(4096);
/// Headend: 65 536 reports hold a whole multiplex's findings during a slow poll
const REMUX_MAX_PENDING_REPORTS_HEADEND: NonZeroUsize = crate::preset_units::non_zero(65_536);
/// Embedded: 32 keys remember one programme's once-only findings; Provisional until measured (#4834): a TS remux run would exercise it.
const REMUX_MAX_REPORT_KEYS_EMBEDDED: usize = 32;
/// Device: 128 keys cover one service and its sibling PIDs
const REMUX_MAX_REPORT_KEYS_DEVICE: usize = 128;
/// Server: 256 keys are the CLI's production reported-once set
const REMUX_MAX_REPORT_KEYS_SERVER: usize = 256;
/// Headend: 2048 keys cover every PID a full multiplex can carry
const REMUX_MAX_REPORT_KEYS_HEADEND: usize = 2048;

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

#[cfg(test)]
mod preset_tests {
    use super::*;

    #[test]
    fn input_id_accessor_round_trip() {
        assert_eq!(InputId::new(9).get(), 9);
    }

    #[test]
    fn profile_presets_are_pinned() {
        let server = RemuxLimits::for_profile(broadcast_core::Profile::Server);
        assert_eq!(server.max_queued_packets_per_input.get(), 16_384);
        assert_eq!(server.si_gate_capacity.get(), 4096);
        assert_eq!(server.max_programmes.get(), 64);

        let headend = RemuxLimits::for_profile(broadcast_core::Profile::Headend);
        assert_eq!(
            headend,
            RemuxLimits {
                max_queued_packets_per_input: crate::preset_units::non_zero(65_536),
                max_displacement: core::time::Duration::from_millis(200),
                startup_wait: core::time::Duration::from_secs(10),
                pre_resolve_packets: 65_536,
                max_burst_packets: crate::preset_units::non_zero(1024),
                max_programmes: crate::preset_units::non_zero(512),
                si_gate_capacity: crate::preset_units::non_zero(65_536),
                max_si_queue_packets: crate::preset_units::non_zero(16_384),
                pcr_max_interval: core::time::Duration::from_millis(100),
                max_pending_reports: crate::preset_units::non_zero(65_536),
                max_report_keys: 2048,
                si_mux: dvb_si::mux::SiMuxLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_rejected(core::num::NonZeroUsize::MIN),
                profile: broadcast_core::Profile::Headend,
            }
        );

        let embedded = RemuxLimits::for_profile(broadcast_core::Profile::Embedded);
        let device = RemuxLimits::for_profile(broadcast_core::Profile::Device);
        assert!(embedded.max_queued_packets_per_input <= device.max_queued_packets_per_input);
        assert!(device.max_queued_packets_per_input <= server.max_queued_packets_per_input);
        assert!(server.max_queued_packets_per_input <= headend.max_queued_packets_per_input);
        assert!(embedded.si_gate_capacity <= device.si_gate_capacity);
        assert!(device.si_gate_capacity <= server.si_gate_capacity);
        assert!(server.si_gate_capacity <= headend.si_gate_capacity);
        assert!(embedded.max_programmes <= device.max_programmes);
        assert!(device.max_programmes <= server.max_programmes);
        assert!(server.max_programmes <= headend.max_programmes);
        assert_eq!(
            headend
                .with_si_gate_capacity(crate::preset_units::non_zero(1))
                .si_gate_capacity
                .get(),
            1
        );
    }
}
