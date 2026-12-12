use super::*;

/// Severity tier per TR 101 290 §5.2 (Tables 5.0a/5.0b/5.0c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Priority {
    /// Table 5.0a — necessary for de-codability.
    First,
    /// Table 5.0b — recommended for continuous or periodic monitoring.
    Second,
    /// Table 5.0c — application-dependant monitoring.
    Third,
}

impl Priority {
    /// Human-readable spec label (TR 101 290 §5.2, Tables 5.0a/5.0b/5.0c).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::First => "first priority",
            Self::Second => "second priority",
            Self::Third => "third priority",
        }
    }
}
broadcast_core::impl_spec_display!(Priority);

/// A TR 101 290 measurement indicator.
///
/// `#[non_exhaustive]` — additional Priority-3 variants may be added later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Indicator {
    // ── Priority 1 (Table 5.0a) ──────────────────────────────────────────
    /// TR 101 290 v1.4.1 Table 5.0a indicator 1.1 — loss of synchronisation
    /// with hysteresis.
    TsSyncLoss,
    /// TR 101 290 v1.4.1 Table 5.0a indicator 1.2 — sync_byte not equal 0x47.
    SyncByteError,
    /// TR 101 290 v1.4.1 Table 5.0a indicator 1.3.a — PAT_error_2.
    PatError2,
    /// TR 101 290 v1.4.1 Table 5.0a indicator 1.4 — Continuity_count_error.
    ContinuityCountError,
    /// TR 101 290 v1.4.1 Table 5.0a indicator 1.5.a — PMT_error_2.
    PmtError2,
    /// TR 101 290 v1.4.1 Table 5.0a indicator 1.6 — PID_error.
    PidError,

    // ── Priority 2 (Table 5.0b) ──────────────────────────────────────────
    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.1 — Transport_error.
    TransportError,
    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.2 — CRC_error.
    CrcError,
    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.3a — PCR_repetition_error.
    PcrRepetitionError,
    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.3b —
    /// PCR_discontinuity_indicator_error.
    PcrDiscontinuityError,
    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.5 — PTS_error.
    PtsError,
    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.6 — CAT_error.
    CatError,

    // ── Priority 3 (Table 5.0c) ──────────────────────────────────────────
    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.1 — NIT_error (bad table_id
    /// on PID 0x0010 + NIT_actual absence).
    NitError,
    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.2 — SI_repetition_error
    /// (maximum interval dimension).
    SiRepetitionError,
    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.4 — Unreferenced_PID: a PID
    /// persists longer than the presence threshold without being referenced
    /// by the PAT/CAT/a PMT or one of the well-known SI PIDs.
    UnreferencedPid,
    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.5 — SDT_error (bad table_id
    /// on PID 0x0011 + SDT_actual absence).
    SdtError,
    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.6 — EIT_error (bad table_id
    /// on PID 0x0012 + EIT P/F actual absence).
    EitError,
    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.7 — RST_error (bad table_id
    /// on PID 0x0013).
    RstError,
    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.8 — TDT_error (bad table_id
    /// on PID 0x0014 + TDT absence).
    TdtError,

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.6.c — EIT_PF_error: if either
    /// section ('0' P or '1' F) of an EIT P/F sub-table is present, both
    /// should exist.
    EitPfError,

    /// TR 101 290 v1.4.1 Table 5.0c — NIT_other_error (3.1.b): interval between
    /// sections with the same `section_number` and `table_id = 0x41` on
    /// PID 0x0010 longer than 10 s.
    NitOtherError,
    /// TR 101 290 v1.4.1 Table 5.0c — SDT_other_error (3.5.b): interval between
    /// sections with the same `section_number` and `table_id = 0x46` on
    /// PID 0x0011 longer than 10 s.
    SdtOtherError,
    /// TR 101 290 v1.4.1 Table 5.0c — EIT_other_error (3.6.b): interval between
    /// EIT P/F other sections with the same `section_number` and
    /// `table_id = 0x4F` on PID 0x0012 longer than 10 s.
    EitOtherError,

    /// TR 101 290 v1.4.1 Table 5.0c — min-gap violation: two sections of the
    /// same `(table_id, section_number)` occurred closer together than the
    /// specified minimum interval (25 ms per Table 5.0c rows 3.1.a, 3.2,
    /// 3.5.a, 3.6.a, 3.7, 3.8).
    SiMinGapError,

    // ── Priority 2 (Table 5.0b) — T-STD ──────────────────────────────────
    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.4 — PCR_accuracy_error.
    ///
    /// **Not implemented**: requires hardware arrival timing with ±500 ns
    /// resolution (ISO/IEC 13818-1 §2.4.2.2). A packet-index-derived arrival
    /// estimate cannot honestly resolve 500 ns, and a false positive is worse
    /// than a gap (c.f. the withdrawn `PtsCheck`). This variant exists for
    /// documentation completeness only and is never emitted by the monitor.
    PcrAccuracyError,

    // ── Priority 3 (Table 5.0c) — T-STD ──────────────────────────────────
    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.3 — Buffer_error.
    ///
    /// Currently checks `TB_buffering_error` (overflow of transport buffer
    /// TBn, 512 bytes per ISO/IEC 13818-1 §2.4.2.3) and
    /// `TBsys_buffering_error` (overflow of TBsys, 512 bytes). The remaining
    /// sub-checks — `MB_buffering_error`, `EB_buffering_error`,
    /// `B_buffering_error`, `Bsys_buffering_error` — require codec-dependent
    /// buffer sizes from descriptors (multiplex_buffer_descriptor,
    /// smoothing_buffer_descriptor) and are deferred until the monitor
    /// parses those descriptors.
    BufferError,

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.9 — Empty_buffer_error.
    ///
    /// Checks that TBn (transport buffer for each elementary stream) and
    /// TBsys (system-information transport buffer) are empty at least once
    /// per second. The MBn check (multiplexing buffer, leak method) is
    /// deferred — it requires the full MBn buffer model with leak-rate
    /// parameters from descriptors.
    EmptyBufferError,

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.10 — Data_delay_error.
    ///
    /// Checks that data delay through the T-STD transport buffers (TBn,
    /// TBsys) does not exceed 1 second (60 s for still-picture video).
    /// The full end-to-end delay through MBn/EBn/Bn is not modelled
    /// (deferred — see `Buffer_error` doc).
    DataDelayError,
}

impl Indicator {
    /// The priority tier this indicator belongs to.
    #[must_use]
    pub fn priority(self) -> Priority {
        match self {
            Self::TsSyncLoss
            | Self::SyncByteError
            | Self::PatError2
            | Self::ContinuityCountError
            | Self::PmtError2
            | Self::PidError => Priority::First,
            Self::TransportError
            | Self::CrcError
            | Self::PcrRepetitionError
            | Self::PcrDiscontinuityError
            | Self::PtsError
            | Self::CatError
            | Self::PcrAccuracyError => Priority::Second,
            Self::NitError
            | Self::SiRepetitionError
            | Self::UnreferencedPid
            | Self::SdtError
            | Self::EitError
            | Self::RstError
            | Self::TdtError
            | Self::BufferError
            | Self::EmptyBufferError
            | Self::DataDelayError
            | Self::EitPfError
            | Self::NitOtherError
            | Self::SdtOtherError
            | Self::EitOtherError
            | Self::SiMinGapError => Priority::Third,
        }
    }

    /// Verbatim indicator name from the TR 101 290 tables.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::TsSyncLoss => "TS_sync_loss",
            Self::SyncByteError => "Sync_byte_error",
            Self::PatError2 => "PAT_error_2",
            Self::ContinuityCountError => "Continuity_count_error",
            Self::PmtError2 => "PMT_error_2",
            Self::PidError => "PID_error",
            Self::TransportError => "Transport_error",
            Self::CrcError => "CRC_error",
            Self::PcrRepetitionError => "PCR_repetition_error",
            Self::PcrDiscontinuityError => "PCR_discontinuity_indicator_error",
            Self::PtsError => "PTS_error",
            Self::CatError => "CAT_error",
            Self::NitError => "NIT_error",
            Self::SiRepetitionError => "SI_repetition_error",
            Self::UnreferencedPid => "Unreferenced_PID",
            Self::SdtError => "SDT_error",
            Self::EitError => "EIT_error",
            Self::RstError => "RST_error",
            Self::TdtError => "TDT_error",
            Self::PcrAccuracyError => "PCR_accuracy_error",
            Self::BufferError => "Buffer_error",
            Self::EmptyBufferError => "Empty_buffer_error",
            Self::DataDelayError => "Data_delay_error",
            Self::EitPfError => "EIT_PF_error",
            Self::NitOtherError => "NIT_other_error",
            Self::SdtOtherError => "SDT_other_error",
            Self::EitOtherError => "EIT_other_error",
            Self::SiMinGapError => "SI_min_gap_error",
        }
    }

    /// The TR 101 290 v1.4.1 Table 5.0c indicator a T-STD main-buffer finding
    /// is reported as: overflow and underflow of MBn, EBn, Bn or Bsys are 3.3
    /// `Buffer_error`, MBn not emptied once per second under the leak method
    /// is 3.9 `Empty_buffer_error`, data delay is 3.10 `Data_delay_error`.
    /// A finding with no Table 5.0c row (an unmodelled stream, the PCR hold
    /// limit) is `None`.
    #[must_use]
    pub fn for_tstd(finding: &tstd_model::Event) -> Option<Self> {
        match finding {
            tstd_model::Event::Overflow { .. } | tstd_model::Event::Underflow { .. } => {
                Some(Self::BufferError)
            }
            tstd_model::Event::NotEmptied { .. } => Some(Self::EmptyBufferError),
            tstd_model::Event::DataDelay { .. } => Some(Self::DataDelayError),
            _ => None,
        }
    }

    /// Clause citation from the spec.
    #[must_use]
    pub fn clause(self) -> &'static str {
        match self {
            Self::TsSyncLoss => "TR 101 290 v1.4.1 Table 5.0a indicator 1.1",
            Self::SyncByteError => "TR 101 290 v1.4.1 Table 5.0a indicator 1.2",
            Self::PatError2 => "TR 101 290 v1.4.1 Table 5.0a indicator 1.3.a",
            Self::ContinuityCountError => "TR 101 290 v1.4.1 Table 5.0a indicator 1.4",
            Self::PmtError2 => "TR 101 290 v1.4.1 Table 5.0a indicator 1.5.a",
            Self::PidError => "TR 101 290 v1.4.1 Table 5.0a indicator 1.6",
            Self::TransportError => "TR 101 290 v1.4.1 Table 5.0b indicator 2.1",
            Self::CrcError => "TR 101 290 v1.4.1 Table 5.0b indicator 2.2",
            Self::PcrRepetitionError => "TR 101 290 v1.4.1 Table 5.0b indicator 2.3a",
            Self::PcrDiscontinuityError => "TR 101 290 v1.4.1 Table 5.0b indicator 2.3b",
            Self::PtsError => "TR 101 290 v1.4.1 Table 5.0b indicator 2.5",
            Self::CatError => "TR 101 290 v1.4.1 Table 5.0b indicator 2.6",
            Self::NitError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.1",
            Self::SiRepetitionError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.2",
            Self::UnreferencedPid => "TR 101 290 v1.4.1 Table 5.0c indicator 3.4",
            Self::SdtError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.5",
            Self::EitError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.6",
            Self::RstError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.7",
            Self::TdtError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.8",
            Self::PcrAccuracyError => "TR 101 290 v1.4.1 Table 5.0b indicator 2.4",
            Self::BufferError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.3",
            Self::EmptyBufferError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.9",
            Self::DataDelayError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.10",
            Self::EitPfError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.6.c",
            Self::NitOtherError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.1.b",
            Self::SdtOtherError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.5.b",
            Self::EitOtherError => "TR 101 290 v1.4.1 Table 5.0c indicator 3.6.b",
            Self::SiMinGapError => {
                "TR 101 290 v1.4.1 Table 5.0c (25 ms minimum-gap dimension of 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8)"
            }
        }
    }
}
broadcast_core::impl_spec_display!(Indicator);

/// One raised conformance error.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ConformanceEvent {
    /// The indicator that was raised.
    pub indicator: Indicator,
    /// Priority tier of the indicator.
    pub priority: Priority,
    /// PID the error concerns, when applicable.
    pub pid: Option<Pid>,
    /// Caller timestamp of the packet that raised it.
    pub at: Duration,
    /// Human-readable specifics (e.g. "expected cc=5, got 7").
    pub detail: String,
    /// The H.222.0 §2.4.2 main-buffer finding behind a 3.3, 3.9 or 3.10
    /// event, when [`Config::with_tstd_reporting`] is on.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub tstd: Option<tstd_model::Event>,
}

/// Diagnostic counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Stats {
    /// Total TS packets fed.
    pub packets: u64,
    /// Total conformance events raised.
    pub events: u64,
    /// Whether the monitor is currently in sync.
    pub in_sync: bool,
}

/// Accumulated count for one TR 101 290 [`Indicator`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct IndicatorCount {
    /// The indicator's name.
    pub indicator: &'static str,
    /// The indicator's priority tier.
    pub priority: &'static str,
    /// The TR 101 290 clause the indicator comes from.
    pub clause: &'static str,
    /// Events observed so far.
    pub count: u64,
}
