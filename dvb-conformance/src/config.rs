use super::*;

/// Configurable hysteresis and timeout parameters.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Config {
    /// Maximum interval between PAT sections (Table 5.0a 1.3.a / note 3).
    /// Default: 500 ms.
    pub pat_max_interval: Duration,
    /// Maximum interval between PMT sections per program_map_PID (1.5.a).
    /// Default: 500 ms.
    pub pmt_max_interval: Duration,
    /// Period after which a referenced PID is considered absent (1.6).
    /// Default: 5 s.
    pub pid_error_period: Duration,
    /// Consecutive good sync bytes to acquire sync (1.1).
    /// Default: 5.
    pub sync_acquire_packets: u8,
    /// Consecutive bad sync bytes to declare sync loss (1.1).
    /// Default: 2.
    pub sync_loss_packets: u8,
    /// Maximum interval between consecutive PCR values on a single PID
    /// (Table 5.0b 2.3a / note 2). Default: 100 ms.
    pub pcr_repetition_limit: Duration,
    /// Maximum legal PCR delta (in time) without a signalled discontinuity
    /// (Table 5.0b 2.3b). Default: 100 ms.
    pub pcr_discontinuity_limit: Duration,
    /// Maximum interval between consecutive PTS values on an elementary-stream
    /// PID (Table 5.0b 2.5 / note 3). Default: 700 ms.
    pub pts_repetition_limit: Duration,
    /// Maximum repetition interval for NIT_actual sections (Table 5.0c 3.2 /
    /// EN 300 468 §5.2.1). Default: 10 s.
    pub si_nit_interval: Duration,
    /// Maximum repetition interval for SDT_actual sections (Table 5.0c 3.2 /
    /// EN 300 468 §5.2.2). Default: 2 s.
    pub si_sdt_interval: Duration,
    /// Maximum repetition interval for EIT P/F actual sections (Table 5.0c
    /// 3.2 / EN 300 468 §5.2.4). Default: 2 s.
    pub si_eit_pf_interval: Duration,
    /// Maximum repetition interval for TDT sections (Table 5.0c 3.2 /
    /// EN 300 468 §5.2.5). Default: 30 s.
    pub si_tdt_interval: Duration,
    /// Persistence threshold before an unreferenced PID is flagged
    /// (Table 5.0c 3.4 / note 1). Default: 500 ms.
    pub unreferenced_pid_period: Duration,
    /// Minimum allowed interval between sections of the same
    /// `(table_id, section_number)` on the same PID
    /// (Table 5.0c rows 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8).
    /// Default: 25 ms.
    pub si_min_gap: Duration,
    /// Maximum interval between `_other` sections with the same
    /// `section_number` (Table 5.0c indicators 3.1.b / 3.5.b / 3.6.b).
    /// Default: 10 s per ETSI TR 101 211 §4.4.
    pub si_other_interval: Duration,
    /// Upper bound on each wire-keyed table the monitor keeps: the SI
    /// minimum-gap timers (the oldest entry is evicted to make room) and the
    /// EIT P/F sub-tables paired for indicator 3.6.c (once full, further
    /// sub-tables go unpaired). A monitor left running on a noisy or hostile
    /// stream needs a finite value: [`Config::for_profile`] sizes it for the
    /// deployment class and `with_max_tracked_si_keys` replaces it.
    pub max_tracked_si_keys: NonZeroUsize,
    /// Caller-supplied codec level values for the H.222.0 §2.4.2 main-buffer
    /// model. No value is chosen by the library: a stream needing a missing
    /// value is reported as [`tstd_model::Event::Unmodelled`].
    pub tstd_levels: LevelValues,
    /// Run the H.222.0 §2.4.2 main-buffer model and report its overflow and
    /// underflow as 3.3, its MBn empty rule as 3.9 and its data delay as 3.10.
    /// Off by default, leaving the indicator stream unchanged.
    pub tstd_reporting: bool,
    /// The program the main-buffer model decodes (H.222.0 §2.4.2.3: one
    /// program at a time); `None` takes the first program whose PMT arrives.
    pub tstd_program: Option<u16>,
    /// Packets of the decoded program the main-buffer model may hold while
    /// it waits for the next PCR (equation 2-5 needs it). Past this bound
    /// the held packets are timed at the last PCR rate, or dropped when the
    /// program has given no rate yet, and
    /// [`tstd_model::Event::HoldLimit`] is reported.
    pub tstd_max_held_packets: NonZeroUsize,
}

/// Embedded: 1024 held packets, about 40 ms of a 38 Mbit/s multiplex.
/// Provisional until measured (#4834).
const TSTD_HELD_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(1024);
/// Device: 4096 held packets, about 100 ms (the 2.3a PCR interval) of a
/// 60 Mbit/s multiplex.
const TSTD_HELD_DEVICE: NonZeroUsize = crate::preset_units::non_zero(4096);
/// Server and Headend: 16 384 held packets, 100 ms of a 245 Mbit/s input.
const TSTD_HELD_SERVER: NonZeroUsize = crate::preset_units::non_zero(16_384);

/// Embedded: 32 tracked SI keys on one program. Provisional until measured (#4834): a conformance monitor run would exercise it.
const TRACKED_KEYS_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(32);
/// Device: 128 tracked SI keys for one service.
const TRACKED_KEYS_DEVICE: NonZeroUsize = crate::preset_units::non_zero(128);
/// Server: 1024 tracked SI keys across a live origin's programs.
const TRACKED_KEYS_SERVER: NonZeroUsize = crate::preset_units::non_zero(1024);
/// Headend: 1024 tracked SI keys, the production value.
const TRACKED_KEYS_HEADEND: NonZeroUsize = crate::preset_units::non_zero(1024);

impl Config {
    /// The TR 101 290 thresholds with the [`broadcast_core::Profile`] bound on
    /// the wire-keyed tables. Every timing stays the specification's; only
    /// the caller's key cap is sized by the profile.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        let mut config = Self::new(profile.select(
            TRACKED_KEYS_EMBEDDED,
            TRACKED_KEYS_DEVICE,
            TRACKED_KEYS_SERVER,
            TRACKED_KEYS_HEADEND,
        ));
        config.tstd_max_held_packets = profile.select(
            TSTD_HELD_EMBEDDED,
            TSTD_HELD_DEVICE,
            TSTD_HELD_SERVER,
            TSTD_HELD_SERVER,
        );
        config
    }

    /// Replace the bound on packets held for PCR timing
    /// ([`tstd_max_held_packets`](Self::tstd_max_held_packets)).
    #[must_use]
    pub const fn with_tstd_max_held_packets(mut self, value: NonZeroUsize) -> Self {
        self.tstd_max_held_packets = value;
        self
    }

    /// Replace the tracked-key cap.
    #[must_use]
    pub fn with_max_tracked_si_keys(mut self, value: NonZeroUsize) -> Self {
        self.max_tracked_si_keys = value;
        self
    }

    /// Supply the codec level tables used by the main T-STD buffer model.
    #[must_use]
    pub const fn with_tstd_levels(mut self, levels: LevelValues) -> Self {
        self.tstd_levels = levels;
        self
    }

    /// Run the main-buffer model and report its findings (see
    /// [`Config::tstd_reporting`]).
    #[must_use]
    pub const fn with_tstd_reporting(mut self) -> Self {
        self.tstd_reporting = true;
        self
    }

    /// Select the program the main-buffer model decodes.
    #[must_use]
    pub const fn with_tstd_program(mut self, program_number: u16) -> Self {
        self.tstd_program = Some(program_number);
        self
    }

    /// Replace the PAT maximum interval.
    #[must_use]
    pub fn with_pat_max_interval(mut self, value: Duration) -> Self {
        self.pat_max_interval = value;
        self
    }

    /// Replace the PMT maximum interval.
    #[must_use]
    pub fn with_pmt_max_interval(mut self, value: Duration) -> Self {
        self.pmt_max_interval = value;
        self
    }

    /// Replace the referenced-PID error period.
    #[must_use]
    pub fn with_pid_error_period(mut self, value: Duration) -> Self {
        self.pid_error_period = value;
        self
    }

    /// Replace the sync-acquisition threshold.
    #[must_use]
    pub fn with_sync_acquire_packets(mut self, value: u8) -> Self {
        self.sync_acquire_packets = value;
        self
    }

    /// Replace the sync-loss threshold.
    #[must_use]
    pub fn with_sync_loss_packets(mut self, value: u8) -> Self {
        self.sync_loss_packets = value;
        self
    }

    /// Replace the PCR repetition limit.
    #[must_use]
    pub fn with_pcr_repetition_limit(mut self, value: Duration) -> Self {
        self.pcr_repetition_limit = value;
        self
    }

    /// Replace the PCR discontinuity limit.
    #[must_use]
    pub fn with_pcr_discontinuity_limit(mut self, value: Duration) -> Self {
        self.pcr_discontinuity_limit = value;
        self
    }

    /// Replace the PTS repetition limit.
    #[must_use]
    pub fn with_pts_repetition_limit(mut self, value: Duration) -> Self {
        self.pts_repetition_limit = value;
        self
    }

    /// Replace the NIT repetition interval.
    #[must_use]
    pub fn with_si_nit_interval(mut self, value: Duration) -> Self {
        self.si_nit_interval = value;
        self
    }

    /// Replace the SDT repetition interval.
    #[must_use]
    pub fn with_si_sdt_interval(mut self, value: Duration) -> Self {
        self.si_sdt_interval = value;
        self
    }

    /// Replace the EIT P/F repetition interval.
    #[must_use]
    pub fn with_si_eit_pf_interval(mut self, value: Duration) -> Self {
        self.si_eit_pf_interval = value;
        self
    }

    /// Replace the TDT repetition interval.
    #[must_use]
    pub fn with_si_tdt_interval(mut self, value: Duration) -> Self {
        self.si_tdt_interval = value;
        self
    }

    /// Replace the unreferenced-PID persistence threshold.
    #[must_use]
    pub fn with_unreferenced_pid_period(mut self, value: Duration) -> Self {
        self.unreferenced_pid_period = value;
        self
    }

    /// Replace the SI minimum-gap interval.
    #[must_use]
    pub fn with_si_min_gap(mut self, value: Duration) -> Self {
        self.si_min_gap = value;
        self
    }

    /// Replace the `_other` section interval.
    #[must_use]
    pub fn with_si_other_interval(mut self, value: Duration) -> Self {
        self.si_other_interval = value;
        self
    }

    /// The TR 101 290 v1.4.1 thresholds with the caller's bound on the
    /// wire-keyed tables ([`max_tracked_si_keys`](Self::max_tracked_si_keys)).
    #[must_use]
    pub(crate) fn new(max_tracked_si_keys: NonZeroUsize) -> Self {
        Self {
            pat_max_interval: Duration::from_millis(DEFAULT_PAT_MAX_INTERVAL_MS),
            pmt_max_interval: Duration::from_millis(DEFAULT_PMT_MAX_INTERVAL_MS),
            pid_error_period: Duration::from_secs(DEFAULT_PID_ERROR_PERIOD_SECS),
            sync_acquire_packets: DEFAULT_SYNC_ACQUIRE_PACKETS,
            sync_loss_packets: DEFAULT_SYNC_LOSS_PACKETS,
            pcr_repetition_limit: Duration::from_millis(DEFAULT_PCR_REPETITION_LIMIT_MS),
            pcr_discontinuity_limit: DEFAULT_PCR_DISCONTINUITY_LIMIT,
            pts_repetition_limit: DEFAULT_PTS_REPETITION_LIMIT,
            si_nit_interval: Duration::from_secs(DEFAULT_SI_NIT_INTERVAL_SECS),
            si_sdt_interval: Duration::from_secs(DEFAULT_SI_SDT_INTERVAL_SECS),
            si_eit_pf_interval: Duration::from_secs(DEFAULT_SI_EIT_PF_INTERVAL_SECS),
            si_tdt_interval: Duration::from_secs(DEFAULT_SI_TDT_INTERVAL_SECS),
            unreferenced_pid_period: Duration::from_millis(DEFAULT_UNREFERENCED_PID_PERIOD_MS),
            si_min_gap: Duration::from_millis(DEFAULT_SI_MIN_GAP_MS),
            si_other_interval: Duration::from_secs(DEFAULT_SI_OTHER_INTERVAL_SECS),
            max_tracked_si_keys,
            tstd_levels: LevelValues::unknown(),
            tstd_reporting: false,
            tstd_program: None,
            tstd_max_held_packets: TSTD_HELD_EMBEDDED,
        }
    }
}

// ── Internal per-PID state ───────────────────────────────────────────────────
