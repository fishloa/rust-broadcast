//! ETSI TR 101 290 V1.4.1 transport-stream conformance monitor: feed TS packets
//! with a caller-supplied monotonic clock and get structured per-indicator
//! events for the first, second and third measurement priorities. The monitor
//! follows the PAT to discover PMTs and elementary-stream PIDs itself, and
//! parses sections through `dvb-si` and `mpeg-ts` (it depends on `mpeg-pes`,
//! `broadcast-common` and `broadcast-core` too). `compliance-probe` drives it
//! over a live trunk; `media-doctor`, `ts-fix`, `multimux` and `transmux` also
//! depend on it.
//!
//! It is sans-IO and owns no clock: every presence and absence check runs on the
//! [`Duration`] passed with each packet, so indicator 2.4
//! (`PCR_accuracy_error`, which needs hardware timestamps) is never emitted.
//! The transport buffers behind indicators 3.3, 3.9 and 3.10 stay in the
//! monitor; [`tstd_model`] adds a standalone H.222.0 §2.4.2 model of Bsys, Bn,
//! MBn and EBn driven with caller-supplied stream parameters. The crate is
//! `no_std` + `alloc` without the `std` feature.
//!
//! # Quickstart
//!
//! ```rust
//! use core::time::Duration;
//! use dvb_conformance::ConformanceMonitor;
//! use mpeg_ts::reader::PacketReader;
//! use mpeg_ts::resync::ResyncConfig;
//! use std::fs::File;
//! use std::num::NonZeroUsize;
//!
//! let file = File::open("../fixtures/ts/m6-single.ts").unwrap();
//! let read_chunk = NonZeroUsize::new(1 << 20).unwrap();
//! let mut monitor = ConformanceMonitor::new(NonZeroUsize::new(1024).unwrap());
//! for (i, pkt) in PacketReader::new(file, read_chunk, ResyncConfig::standard()).enumerate() {
//!     let pkt = pkt.unwrap();
//!     let t = Duration::from_micros(i as u64 * 40);
//!     for event in monitor.feed(&pkt, t) {
//!         eprintln!("[{}] {} (clause {}): {}", event.priority.name(),
//!                   event.indicator.name(), event.indicator.clause(), event.detail);
//!     }
//! }
//! let stats = monitor.stats();
//! assert!(stats.packets > 0 && stats.in_sync);
//! ```
//!
//! # How do I...
//!
//! - Monitor a capture and read the headline stats: [`ConformanceMonitor`],
//!   `examples/monitor_stream.rs`.
//! - Break the findings down by priority and indicator: [`Priority`],
//!   [`ConformanceEvent`], `examples/priority_breakdown.rs`.
//! - Tune the thresholds (PAT interval, sync hysteresis, PCR and PTS limits, SI
//!   intervals): [`Config`] with [`ConformanceMonitor::with_config`],
//!   `examples/custom_config.rs`.
//! - Get accumulated counts per indicator: [`ConformanceMonitor::indicator_counts`]
//!   and [`IndicatorCount`], `examples/custom_config.rs`.
//! - Look up the spec clause of an indicator: [`Indicator::clause`], shown in
//!   the quickstart above.
//! - Check continuity counters without the monitor: [`rules::ContinuityCounterTracker`],
//!   `examples/rules_standalone.rs`.
//! - Judge a PCR step or the sync byte on their own: [`rules::pcr_discontinuity`]
//!   and [`rules::sync_byte_error`], `examples/rules_standalone.rs`.
//! - Check PTS repetition on its own: [`rules::PtsRepetitionTracker`],
//!   `examples/rules_standalone.rs`.
//! - Read the standard SI repetition intervals: [`repetition::RepetitionTable`],
//!   `examples/custom_config.rs`.
//! - Restrict a per-PCR-PID metric to the PIDs the stream designates:
//!   [`ConformanceMonitor::declares_pcr_pid`], no example yet.
//! - Serialise events to JSON: [`ConformanceEvent`] with the `serde` feature, no
//!   example yet.
//!
//! # Modules
//!
//! Monitor and vocabulary, at the crate root: [`ConformanceMonitor`], [`Config`],
//! [`ConformanceEvent`], [`Indicator`], [`Priority`], [`Stats`] and
//! [`IndicatorCount`].
//!
//! Rules and tables: [`rules`] (the individual indicator rules, usable without
//! the monitor), [`repetition`] (the TR 101 211 §4.4 section intervals),
//! [`tstd_model`] (H.222.0 §2.4.2 main buffers).
//!
//! # Choosing limits
//!
//! `Config` has no `Default`. It offers
//! `for_profile(broadcast_core::Profile)` for the caller's bound on tracked
//! SI keys, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The TR 101 290 timing thresholds stay the specification's in every
//! profile; only `max_tracked_si_keys` is sized. `ConformanceMonitor` has the
//! same `for_profile` constructor.
//!
//! # Feature flags
//!
//! - `std` (default): forwards `std` to `broadcast-common`, `broadcast-core`,
//!   `dvb-si`, `mpeg-pes` and `mpeg-ts`; off gives `no_std` + `alloc`.
//! - `serde`: serialize-only `serde::Serialize` on [`ConformanceEvent`],
//!   [`Indicator`], [`Priority`] and [`Stats`].
//!
//! # Spec citations
//!
//! ETSI TR 101 290 V1.4.1 §5.2.1 Table 5.0a (indicators 1.1 to 1.6), §5.2.2 Table
//! 5.0b (2.1 to 2.3b, 2.5, 2.6), §5.2.3 Table 5.0c (3.1 to 3.10); ETSI
//! TR 101 211 V1.9.1 §4.4 (minimum repetition rates); ITU-T H.222.0 / ISO/IEC
//! 13818-1 §2.4.3.3 (continuity counter and legal duplicates), §2.4.2.4 (T-STD
//! transport buffers); ETSI EN 300 468 (SI table-id sets). Transcriptions:
//! `private/specs-verified/dvb/dvb-conformance/`.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]
extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod preset_units;
mod tstd;
pub mod tstd_model;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroUsize;
use core::time::Duration;

use broadcast_common::modular::{Modulus, Unwrapper};
use tstd::TstdModel;
use tstd_model::{LevelValues, Tstd as MainTstd};

/// 33-bit PTS/DTS modulus (H.222.0 §2.4.3.4).
const MODULUS_33: Modulus = Modulus::new::<33>();
/// `PES_packet_length` field offset (H.222.0 §2.4.3.7).
const PES_LENGTH_OFFSET: usize = 4;
/// Bytes occupied by the optional PES header itself, including its length
/// field, before the first `PES_packet_data_byte`.
const PES_HEADER_LENGTH_BYTES: usize = 6;
/// PCR_base is 1/300 of the 27 MHz clock (H.222.0 §2.4.3.4).
const PCR_EXTENSION_DIVISOR: u64 = 300;

pub mod repetition;
pub mod rules;

/// The default repetition intervals, referenced by the `const` defaults above.
const REPETITION: repetition::RepetitionTable = repetition::RepetitionTable::STANDARD;

use broadcast_core::Parse;
use broadcast_core::units::{MICROS_PER_MILLI, MICROS_PER_SEC, MILLIS_PER_SEC};
use dvb_si::tables::eit::EitSection;
use dvb_si::tables::pat::{PatSection, TABLE_ID as PAT_TABLE_ID};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::section::Section;
use mpeg_ts::ts::{ContinuityCounter, ScramblingControl, SectionReassembler, TsHeader, TsPacket};

// ── Named PID constants ─────────────────────────────────────────────────────

/// PID 0x0000 — Program Association Table (ISO/IEC 13818-1 §2.4.4.4).
const PID_PAT: Pid = Pid::from_const(0x0000);
/// PID 0x0001 — Conditional Access Table (ISO/IEC 13818-1 §2.4.4.7).
const PID_CAT: Pid = Pid::from_const(0x0001);
/// PID 0x0010 — Network Information Table (EN 300 468 §5.2.1).
const PID_NIT: Pid = Pid::from_const(0x0010);
/// PID 0x0011 — SDT/BAT (EN 300 468 §5.2.2 / §5.2.3).
const PID_SDT_BAT: Pid = Pid::from_const(0x0011);
/// PID 0x0012 — Event Information Table (EN 300 468 §5.2.4).
const PID_EIT: Pid = Pid::from_const(0x0012);
/// PID 0x0013 — Running Status Table (EN 300 468 §5.2.8).
const PID_RST: Pid = Pid::from_const(0x0013);
/// PID 0x0014 — TDT/TOT (EN 300 468 §5.2.5 / §5.2.6).
const PID_TDT_TOT: Pid = Pid::from_const(0x0014);
/// PID 0x1FFF — Null/padding packets (ISO/IEC 13818-1 §2.4.3.3).
const PID_NULL: Pid = Pid::from_const(0x1FFF);
/// Highest PID H.222.0 §2.4.2.4 routes to TBsys without a PMT lookup.
const PID_SYSTEM_MAX: u16 = 0x0003;
/// PES PTS/DTS tick rate, 90 kHz (H.222.0 §2.4.3.4).
const PTS_TICKS_PER_SEC: u64 = 90_000;
/// Two-channel ADTS audio (H.222.0 §2.4.2.4 BSn table row 1..2).
const ADTS_STEREO_CHANNELS: u8 = 2;

/// Well-known SI/PSI PIDs on which CRC-checked long-form sections appear.
const SI_PIDS: [Pid; 7] = [
    PID_PAT,
    PID_CAT,
    PID_NIT,
    PID_SDT_BAT,
    PID_EIT,
    PID_RST,
    PID_TDT_TOT,
];

/// Reserved-for-future-use PID range (ISO/IEC 13818-1 Table 2-3) — exempt
/// from Unreferenced_PID (TR 101 290 v1.4.1 Table 5.0c indicator 3.4).
const RESERVED_PID_MIN: u16 = 0x0002;
/// Upper (inclusive) bound of the reserved PID range.
const RESERVED_PID_MAX: u16 = 0x000F;

// ── Default timing constants ────────────────────────────────────────────────

/// TR 101 290 v1.4.1 Table 5.0a note 3 / TS 101 154 V2.10.1 §4.1.7 — PAT maximum
/// interval (0.5 s per Table 5.0a row 1.3.a; TS 101 154 V2.10.1 §4.1.7 says should repeat within 100 ms, shall in distribution).
const DEFAULT_PAT_MAX_INTERVAL_MS: u64 = 500;

/// TR 101 290 v1.4.1 Table 5.0a row 1.5.a / note 3 — PMT maximum interval.
const DEFAULT_PMT_MAX_INTERVAL_MS: u64 = 500;

/// TR 101 290 v1.4.1 §5.2.1 accompanying text (1.6) — PID_error period.
const DEFAULT_PID_ERROR_PERIOD_SECS: u64 = 5;

/// TR 101 290 v1.4.1 §5.2.1 accompanying text (1.1) — sync acquisition
/// threshold: five consecutive correct sync bytes.
const DEFAULT_SYNC_ACQUIRE_PACKETS: u8 = 5;

/// TR 101 290 v1.4.1 §5.2.1 accompanying text (1.1) — sync loss threshold:
/// two or more consecutive corrupted sync bytes.
const DEFAULT_SYNC_LOSS_PACKETS: u8 = 2;

/// TR 101 290 v1.4.1 Table 5.0b indicator 2.3a / note 2 — PCR maximum
/// repetition interval (100 ms; note 2 removed the 40 ms limit).
const DEFAULT_PCR_REPETITION_LIMIT_MS: u64 = 100;

/// TR 101 290 v1.4.1 Table 5.0b indicator 2.3b — PCR discontinuity indicator
/// maximum interval, as the shared rule defines it.
const DEFAULT_PCR_DISCONTINUITY_LIMIT: Duration = rules::PCR_DISCONTINUITY_LIMIT;

/// TR 101 290 v1.4.1 Table 5.0b indicator 2.5 / note 3 — PTS maximum
/// repetition interval, as the shared rule defines it.
const DEFAULT_PTS_REPETITION_LIMIT: Duration = rules::PTS_REPETITION_LIMIT;

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.2 — NIT_actual maximum repetition
/// interval; the table itself is [`repetition::NIT_ACTUAL`].
const DEFAULT_SI_NIT_INTERVAL_SECS: u64 = REPETITION.nit_actual_max.as_secs();

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.2 — SDT_actual maximum repetition
/// interval; the table itself is [`repetition::SDT_ACTUAL`].
const DEFAULT_SI_SDT_INTERVAL_SECS: u64 = REPETITION.sdt_actual_max.as_secs();

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.2 — EIT P/F actual maximum
/// repetition interval; the table itself is [`repetition::EIT_PF_ACTUAL`].
const DEFAULT_SI_EIT_PF_INTERVAL_SECS: u64 = REPETITION.eit_pf_actual_max.as_secs();

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.2 — TDT maximum repetition
/// interval; the table itself is [`repetition::TDT`].
const DEFAULT_SI_TDT_INTERVAL_SECS: u64 = REPETITION.tdt_max.as_secs();

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.4 / note 1 — Unreferenced_PID
/// persistence threshold (0,5 s). Transitions shorter than this (e.g. a PID
/// seen briefly before its PMT arrives) are not errors.
const DEFAULT_UNREFERENCED_PID_PERIOD_MS: u64 = 500;

// ── 25 ms minimum-gap constants (Table 5.0c rows 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8)

/// TR 101 290 v1.4.1 Table 5.0c — minimum interval between sections of the
/// same `(table_id, section_number)` on the same PID; the table itself is
/// [`repetition::MINIMUM`].
const DEFAULT_SI_MIN_GAP_MS: u64 = REPETITION.minimum.as_millis() as u64;

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.1.b / 3.5.b / 3.6.b — maximum
/// interval between `_other` sections with the same `section_number` on the
/// same PID (ETSI TR 101 211 §4.4); the table itself is
/// [`repetition::OTHER_TABLES`].
const DEFAULT_SI_OTHER_INTERVAL_SECS: u64 = REPETITION.other_tables_max.as_secs();

// ── PCR / PES constants ─────────────────────────────────────────────────────

/// PCR modulus on the 27 MHz clock (`2^33 × 300`, ISO/IEC 13818-1 §2.4.3.5)
/// and the 27 MHz clock rate: both owned by `broadcast_common::clock33`.
use broadcast_common::clock33::{Clock27, PCR_HZ as CLOCK_27MHZ};

/// EIT P/F sections that carry a presence requirement: '0' (present) and '1'
/// (following).
const EIT_PF_SECTIONS: usize = 2;

/// Occurrences of an `_other` section before SI_repetition_error may report —
/// the first sighting only arms the interval check.
const SI_OTHER_MIN_OCCURRENCES: u64 = 2;

/// T-STD transport-buffer leak rate assumed before a bitrate can be estimated
/// (bytes per second).
const INITIAL_TB_LEAK_RATE_BYTES_PER_SEC: u64 = 1_000_000;

/// T-STD transport-buffer leak rate used for the first millisecond of a PID's
/// history, before the effective bitrate estimate exists (bytes per second).
const BOOTSTRAP_TB_LEAK_RATE_BYTES_PER_SEC: u64 = 5_000_000;

/// CAT `table_id` value (ISO/IEC 13818-1 §2.4.4.7).
const CAT_TABLE_ID: u8 = dvb_si::table_id::TableId::Cat as u8;

/// NIT_actual `table_id` (EN 300 468 §5.2.1, table_id 0x40).
const NIT_ACTUAL_TABLE_ID: u8 = dvb_si::table_id::TableId::NetworkInformationActual as u8;

/// SDT_actual `table_id` (EN 300 468 §5.2.2, table_id 0x42).
const SDT_ACTUAL_TABLE_ID: u8 = dvb_si::table_id::TableId::ServiceDescriptionActual as u8;

/// EIT P/F actual `table_id` (EN 300 468 §5.2.4, table_id 0x4E).
const EIT_PF_ACTUAL_TABLE_ID: u8 = dvb_si::table_id::TableId::EventInformationPfActual as u8;

/// TDT `table_id` (EN 300 468 §5.2.5, table_id 0x70).
const TDT_TABLE_ID: u8 = dvb_si::table_id::TableId::TimeAndDate as u8;

/// NIT_other `table_id` (EN 300 468 §5.2.1, table_id 0x41).
const NIT_OTHER_TABLE_ID: u8 = dvb_si::table_id::TableId::NetworkInformationOther as u8;

/// SDT_other `table_id` (EN 300 468 §5.2.3, table_id 0x46).
const SDT_OTHER_TABLE_ID: u8 = dvb_si::table_id::TableId::ServiceDescriptionOther as u8;

/// BAT `table_id` (EN 300 468 §5.2.2, table_id 0x4A — allowed alongside SDT
/// on PID 0x0011).
const BAT_TABLE_ID: u8 = dvb_si::table_id::TableId::BouquetAssociation as u8;

/// EIT P/F other `table_id` (EN 300 468 §5.2.4, table_id 0x4F).
const EIT_PF_OTHER_TABLE_ID: u8 = dvb_si::table_id::TableId::EventInformationPfOther as u8;

/// RST `table_id` (EN 300 468 §5.2.8, table_id 0x71).
const RST_TABLE_ID: u8 = dvb_si::table_id::TableId::RunningStatus as u8;

/// Stuffing table (`ST`) `table_id` — allowed filler on every SI PID covered
/// by Table 5.0c (EN 300 468 §5.2.9, table_id 0x72).
const STUFFING_TABLE_ID: u8 = dvb_si::table_id::TableId::Stuffing as u8;

/// TOT `table_id` (EN 300 468 §5.2.6, table_id 0x73 — allowed alongside TDT
/// on PID 0x0014).
const TOT_TABLE_ID: u8 = dvb_si::table_id::TableId::TimeOffset as u8;

// ── Public types ─────────────────────────────────────────────────────────────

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

    /// A typed H.222.0 §2.4.2 T-STD finding that has no TR 101 290
    /// indicator (for example an unmodelled stream). Never emitted without
    /// caller opt-in.
    TstdEvent,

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
            | Self::TstdEvent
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
            Self::TstdEvent => "TSTD_event",
            Self::EitPfError => "EIT_PF_error",
            Self::NitOtherError => "NIT_other_error",
            Self::SdtOtherError => "SDT_other_error",
            Self::EitOtherError => "EIT_other_error",
            Self::SiMinGapError => "SI_min_gap_error",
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
            Self::TstdEvent => "ITU-T H.222.0 (08/2023) §2.4.2",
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
    /// A typed H.222.0 §2.4.2 T-STD finding, when this event came from the
    /// main-buffer model. Existing TR 101 290 indicator timing is unchanged.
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
    /// model. No values are chosen by the library: streams needing a missing
    /// value are reported as unmodelled.
    pub tstd_levels: LevelValues,
    /// Report H.222.0 main-buffer findings through [`ConformanceEvent`].
    /// Off by default so the existing TR 101 290 indicator stream is unchanged.
    pub tstd_reporting: bool,
    /// Caller's TS byte rate for Rsys (H.222.0 §2.4.2.4 equation 2-7).
    /// When absent the monitor estimates it from packet arrival times.
    pub tstd_transport_rate: Option<u64>,
    /// Caller's coded stream bit rate for AVC/HEVC/VVC when not in the PMT.
    pub tstd_stream_rate_bps: Option<u64>,
}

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
        Self::new(profile.select(
            TRACKED_KEYS_EMBEDDED,
            TRACKED_KEYS_DEVICE,
            TRACKED_KEYS_SERVER,
            TRACKED_KEYS_HEADEND,
        ))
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

    /// Emit typed main-buffer findings as conformance events.
    #[must_use]
    pub const fn with_tstd_reporting(mut self) -> Self {
        self.tstd_reporting = true;
        self
    }

    /// Supply the TS byte rate used by Rsys (equation 2-7).
    #[must_use]
    pub const fn with_tstd_transport_rate(mut self, bytes_per_sec: u64) -> Self {
        self.tstd_transport_rate = Some(bytes_per_sec);
        self
    }

    /// Supply the coded bit rate used by AVC/HEVC/VVC Rxn (H.222.0 §2.14.3.1).
    #[must_use]
    pub const fn with_tstd_stream_rate_bps(mut self, bps: u64) -> Self {
        self.tstd_stream_rate_bps = Some(bps);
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
            tstd_transport_rate: None,
            tstd_stream_rate_bps: None,
        }
    }
}

// ── Internal per-PID state ───────────────────────────────────────────────────

/// Timer state for a presence/absence check (shared by 1.3.a, 1.5.a, 1.6).
///
/// W-CONF-1 (#1096): a *presence* timer (1.3.a PAT, 1.5.a PMT) is refreshed
/// only by a **completed section** of the monitored table — TR 101 290
/// Table 5.0a 1.3.a reads "Sections with table_id 0x00 do not occur at
/// least every 0,5 s on PID 0x0000", so payload bytes that never assemble
/// into a section, or that assemble into a CRC-failing or wrong-table_id
/// section, must not keep the timer fresh.
///
/// W-CONF-4 (#1096): a timer built with [`unarmed`](Self::unarmed) has no
/// meaningful `last_seen` yet, and the timeout check skips it until
/// something arms it. The caller clock may start anywhere (zero, a
/// UNIX-epoch or a PCR-derived time), so a zero-initialised `last_seen`
/// compared against an epoch-based clock would fire 1.3.a/1.5.a/1.6 on the
/// first packet.
struct PresenceTimer {
    last_seen: Duration,
    reported: bool,
    /// Whether `last_seen` has been initialised from the caller clock. While
    /// false, the timeout check skips this timer.
    armed: bool,
}

impl PresenceTimer {
    /// A timer that has not yet been anchored to the caller clock.
    const fn unarmed() -> Self {
        Self {
            last_seen: Duration::ZERO,
            reported: false,
            armed: false,
        }
    }

    /// Record that the monitored table/PID occurred at `t`, re-arming the
    /// timeout.
    fn refresh(&mut self, t: Duration) {
        self.last_seen = t;
        self.reported = false;
        self.armed = true;
    }

    /// Anchor the absence window to the caller clock at `t` without pretending
    /// the monitored table was seen.
    ///
    /// Used for a reference that has only just been *discovered* — a
    /// program_map_PID that the PAT has only now listed, or an ES PID that a
    /// PMT version has only now added. Absence is then measured from the
    /// discovery rather than from zero on the caller clock, which is what
    /// otherwise produces an absence that includes time before the reference
    /// existed (W-CONF-4, #1096). Idempotent: an already-armed timer keeps its
    /// own `last_seen`.
    fn anchor(&mut self, t: Duration) {
        if self.armed {
            return;
        }
        self.last_seen = t;
        self.armed = true;
    }
}

/// State tracked for each program_map_PID signalled by the PAT.
struct PmtTracking {
    timer: PresenceTimer,
    reassembler: SectionReassembler,
}

/// State tracked for each elementary-stream PID referenced by a PMT.
struct EsTracking {
    timer: PresenceTimer,
}

/// Per-PID PCR tracking state (indicators 2.3a, 2.3b).
struct PcrState {
    last_pcr_27mhz: Clock27,
    last_pcr_time: Duration,
    initialised: bool,
    /// 2.3a already raised for the current silent stretch; the next PCR
    /// clears it.
    silence_reported: bool,
}

/// Per-PID PTS tracking state (indicator 2.5).
struct PtsState {
    last_pts_time: Duration,
    armed: bool,
}

/// Per-PID section reassembly state for the well-known SI/PSI PIDs.
struct SiReassembly {
    reassembler: SectionReassembler,
}

/// Timer state for an SI table repetition-interval check (indicator 3.2).
/// Lazily armed — only starts checking after the first section of that
/// table_id is seen.
struct SiRepetitionTimer {
    last_seen: Duration,
    reported: bool,
    armed: bool,
}

impl SiRepetitionTimer {
    const fn unarmed() -> Self {
        Self {
            last_seen: Duration::ZERO,
            reported: false,
            armed: false,
        }
    }
}

/// Tracking state for a candidate Unreferenced_PID (indicator 3.4): the time
/// this PID was first observed while NOT part of the referenced set.
struct UnreferencedPidTracking {
    first_seen: Duration,
    reported: bool,
}

/// Per-**sub-table** last-seen tracking for the 25 ms minimum-gap dimension
/// (indicators 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8).
///
/// W-CONF-3 (#1096): ETSI TR 101 211 §4.4 — the clause TR 101 290 Table 5.0c
/// cites for this dimension — defines the section interval per sub-table, i.e.
/// per `(pid, table_id, table_id_extension)`, "same or different
/// `section_number`". The old key included `section_number` and omitted
/// `table_id_extension`, which both produced false `SI_min_gap_error`s
/// (back-to-back section 0s of different EIT P/F services share a
/// `section_number` but are different sub-tables) and false negatives
/// (consecutive sections 0/1/2 of one sub-table sent 1 ms apart were never
/// flagged).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct MinGapKey {
    pid: Pid,
    table_id: u8,
    table_id_extension: u16,
}

/// State for a single `_other` section_number repetition check (indicators
/// 3.1.b / 3.5.b / 3.6.b). Lazily armed — only checks after the second
/// occurrence of the section is seen (so a stream that legitimately carries no
/// `_other` table is never flagged).
struct OtherRepetitionState {
    /// How many times this `(table_id, section_number)` has been seen.
    occurrences: u64,
    /// Time of the most recent section.
    last_seen: Duration,
}

/// Per-sub-table EIT P/F pairing state (indicator 3.6.c).
/// A sub-table is identified by `(service_id, transport_stream_id,
/// original_network_id)`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct EitSubTableKey {
    service_id: u16,
    transport_stream_id: u16,
    original_network_id: u16,
}

/// Tracking for whether section '0' (present) and/or section '1' (following)
/// have been seen for a given EIT P/F sub-table.
struct EitPfPairState {
    has_section_0: bool,
    has_section_1: bool,
    /// True once the pairing error has been emitted for this sub-table.
    reported: bool,
    /// Timestamp when the first incomplete observation was made (one section
    /// seen without the other). The error fires only after the EIT P/F
    /// repetition interval (2 s) has elapsed since this timestamp, giving the
    /// partner section time to arrive.
    first_incomplete_at: Option<Duration>,
}

// ── ConformanceMonitor ───────────────────────────────────────────────────────

/// ETSI TR 101 290 transport-stream conformance monitor.
///
/// Feed one TS packet at a time via [`feed`](Self::feed); each call returns
/// the events raised by that packet. The monitor is synchronous and
/// single-threaded — no interior mutability, no async.
pub struct ConformanceMonitor {
    config: Config,
    events: Vec<ConformanceEvent>,
    stats: Stats,
    indicator_counts: BTreeMap<&'static str, IndicatorCount>,

    // Sync hysteresis state machine (1.1)
    in_sync: bool,
    good_run: u8,
    bad_run: u8,

    // Per-PID continuity counter (1.4), judged by the shared rule.
    cc_tracker: rules::ContinuityCounterTracker,

    // PAT section reassembly + timing (1.3.a)
    pat_reassembler: SectionReassembler,
    /// 1.3.a presence timer: refreshed only by a completed, CRC-valid
    /// table_id 0x00 section, and armed from the caller clock, never from
    /// `Duration::ZERO` (W-CONF-1, W-CONF-4, #1096).
    pat_timer: PresenceTimer,
    /// Whether the T-STD model has been anchored to the caller clock
    /// (W-CONF-4, #1096).
    tstd_anchored: bool,

    // PMT section reassembly + timing per program_map_PID (1.5.a)
    pmt_trackings: BTreeMap<Pid, PmtTracking>,

    // Referenced ES PID timing (1.6)
    es_trackings: BTreeMap<Pid, EsTracking>,

    // Well-known SI/PSI section reassembly + CRC checking (2.2)
    si_reassemblies: BTreeMap<Pid, SiReassembly>,

    // Per-PID PCR tracking (2.3a, 2.3b)
    pcr_states: BTreeMap<Pid, PcrState>,

    // PCR_PID each currently referenced program_map_PID's latest PMT declares.
    // Keyed by program_map_PID so the PAT rebuild prunes a departed program.
    declared_pcr_pids: BTreeMap<Pid, Pid>,

    // Per-PID PTS tracking (2.5)
    pts_states: BTreeMap<Pid, PtsState>,

    // CAT tracking (2.6)
    cat_seen: bool,
    scrambled_without_cat_reported: bool,

    // SI repetition-interval timers keyed by table_id (3.2)
    si_timers: BTreeMap<u8, SiRepetitionTimer>,
    eit_pf_section_timers: [SiRepetitionTimer; EIT_PF_SECTIONS],

    // Unreferenced_PID candidate tracking (3.4)
    unreferenced_pid_timers: BTreeMap<Pid, UnreferencedPidTracking>,

    // Per-sub-table `(pid, table_id, table_id_extension)` min-gap tracking
    // (25 ms minimum-gap dimension of 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8)
    min_gap_timers: BTreeMap<MinGapKey, Duration>,

    // Per-section_number `_other` repetition tracking (3.1.b / 3.5.b / 3.6.b)
    other_repetition_timers: BTreeMap<(u8, u8), OtherRepetitionState>,

    // EIT P/F pairing tracking per sub-table (3.6.c)
    eit_pf_pairs: BTreeMap<EitSubTableKey, EitPfPairState>,

    // Earliest clock at which any armed, unreported timeout can expire. The
    // sweeps run only at or after this deadline, and on a newly noted timer.
    next_timeout_check: Duration,
    timeout_sweep_due: bool,
    #[cfg(test)]
    use_oracle_sweeps: bool,

    // T-STD buffer model (3.3, 3.9, 3.10)
    tstd: TstdModel,
    // H.222.0 §2.4.2 main-buffer model (Bsys, Bn, MBn, EBn).
    main_tstd: MainTstd,
    tstd_streams: BTreeSet<Pid>,
    tstd_adts_pids: BTreeSet<Pid>,
    tstd_reported: BTreeSet<Pid>,
    dts_unwrappers: BTreeMap<Pid, Unwrapper>,
    pcr90_unwrapper: Unwrapper,
    last_stc90: Option<i128>,
    last_mbn_empty_check: Option<u64>,
    pending_decode_at: BTreeMap<Pid, Duration>,
    dts_origin: BTreeMap<Pid, (i128, Duration)>,
    pending_au_bytes: BTreeMap<Pid, u64>,
    pending_received_bytes: BTreeMap<Pid, u64>,
    transport_bytes: u64,
    transport_first: Option<Duration>,
}

impl ConformanceMonitor {
    /// Create a monitor with the TR 101 290 thresholds and the caller's bound
    /// on the wire-keyed tables (see [`Config::max_tracked_si_keys`]).
    pub fn new(max_tracked_si_keys: NonZeroUsize) -> Self {
        Self::with_config(Config::new(max_tracked_si_keys))
    }

    /// Create a monitor with the [`broadcast_core::Profile`] tracked-key cap.
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self::with_config(Config::for_profile(profile))
    }

    /// Create a monitor with the given configuration.
    pub fn with_config(config: Config) -> Self {
        let mut si_reassemblies = BTreeMap::new();
        for &pid in &SI_PIDS {
            si_reassemblies.insert(
                pid,
                SiReassembly {
                    reassembler: SectionReassembler::default(),
                },
            );
        }
        Self {
            config,
            events: Vec::new(),
            stats: Stats {
                packets: 0,
                events: 0,
                in_sync: false,
            },
            indicator_counts: BTreeMap::new(),
            in_sync: false,
            good_run: 0,
            bad_run: 0,
            cc_tracker: rules::ContinuityCounterTracker::new(),
            pat_reassembler: SectionReassembler::default(),
            pat_timer: PresenceTimer::unarmed(),
            pmt_trackings: BTreeMap::new(),
            es_trackings: BTreeMap::new(),
            si_reassemblies,
            pcr_states: BTreeMap::new(),
            declared_pcr_pids: BTreeMap::new(),
            pts_states: BTreeMap::new(),
            cat_seen: false,
            scrambled_without_cat_reported: false,
            si_timers: BTreeMap::new(),
            eit_pf_section_timers: [SiRepetitionTimer::unarmed(), SiRepetitionTimer::unarmed()],
            unreferenced_pid_timers: BTreeMap::new(),
            min_gap_timers: BTreeMap::new(),
            other_repetition_timers: BTreeMap::new(),
            eit_pf_pairs: BTreeMap::new(),
            next_timeout_check: Duration::ZERO,
            timeout_sweep_due: true,
            #[cfg(test)]
            use_oracle_sweeps: false,
            tstd: TstdModel::new(Duration::ZERO),
            tstd_anchored: false,
            main_tstd: MainTstd::new(1, Duration::ZERO),
            tstd_streams: BTreeSet::new(),
            tstd_adts_pids: BTreeSet::new(),
            tstd_reported: BTreeSet::new(),
            dts_unwrappers: BTreeMap::new(),
            pcr90_unwrapper: Unwrapper::new(MODULUS_33),
            last_stc90: None,
            last_mbn_empty_check: None,
            pending_decode_at: BTreeMap::new(),
            dts_origin: BTreeMap::new(),
            pending_au_bytes: BTreeMap::new(),
            pending_received_bytes: BTreeMap::new(),
            transport_bytes: 0,
            transport_first: None,
        }
    }

    /// Events raised by the most recent [`Self::feed`] call (or by a direct
    /// model event collection in tests).
    #[must_use]
    pub fn events(&self) -> &[ConformanceEvent] {
        &self.events
    }

    /// Read-only view of the H.222.0 §2.4.2 main-buffer model driven by this
    /// monitor. Findings are emitted through [`ConformanceEvent::tstd`] when
    /// enabled with [`Config::with_tstd_reporting`].
    #[must_use]
    pub const fn main_tstd(&self) -> &tstd_model::Tstd {
        &self.main_tstd
    }

    /// Feed ONE TS packet (any length; 188 expected) with its caller-supplied
    /// arrival time `t`.
    ///
    /// `t` must be monotonic non-decreasing across calls (documented but not
    /// enforced). Returns the events raised by this packet.
    pub fn feed(&mut self, ts_packet: &[u8], t: Duration) -> &[ConformanceEvent] {
        self.events.clear();
        self.stats.packets += 1;

        // ── Step 2: Sync byte check (1.2) ─────────────────────────────────
        let sync_ok = !rules::sync_byte_error(ts_packet);
        if !sync_ok {
            self.emit(Indicator::SyncByteError, None, t, "sync_byte != 0x47");
        }

        self.update_sync_state(sync_ok, t);

        // Per the doc: "If indicator 1.1 is activated then all other
        // indicators are invalid." While not in sync, suppress all other
        // indicators.
        if !self.in_sync {
            return &self.events;
        }

        // ── Step 4: Parse TS packet ───────────────────────────────────────
        let packet = match TsPacket::parse(ts_packet) {
            Ok(p) => p,
            Err(_) => return &self.events,
        };
        let header = &packet.header;
        let pid = header.pid;

        // ── 2.1 Transport_error (Table 5.0b indicator 2.1) ──────────────
        if header.tei {
            self.emit(
                Indicator::TransportError,
                Some(pid),
                t,
                format!("transport_error_indicator set on PID 0x{pid:04X}"),
            );
        }

        // ── Step 5: Continuity_count_error (1.4) ─────────────────────────
        let mut duplicate = false;
        if pid != PID_NULL {
            // W-CONF-5 (#1096): the discontinuity indicator is taken from the
            // adaptation field `TsPacket::parse` already decoded, so the
            // continuity check and the discontinuity decision cannot disagree
            // and no raw bit-masking is needed here.
            let discontinuity = packet
                .adaptation_field()
                .and_then(|af| af.ok())
                .is_some_and(|af| af.discontinuity_indicator);
            duplicate = self.check_cc(
                pid,
                header.continuity_counter,
                header.has_payload(),
                t,
                ts_packet,
                discontinuity,
            );
        }

        self.check_scrambling(pid, header, t);

        // ── Step 6: Section reassembly — PAT ─────────────────────────────
        //
        // W-CONF-4 (#1096): before anything reaches the T-STD model, anchor its
        // relative windows (TBsys/TBn empty-interval and data-delay checks,
        // indicators 3.9/3.10) to the caller clock. That clock may start at the
        // UNIX epoch or at a PCR-derived value rather than at zero, so a
        // `Duration::ZERO` window boundary makes the first packet look like an
        // arbitrarily long interval.
        if !self.tstd_anchored {
            self.tstd_anchored = true;
            self.tstd.anchor(t);
        }

        let payload = packet.payload;
        self.feed_pat(pid, header, payload, duplicate, t);
        self.feed_pmt(pid, header, payload, duplicate, t);
        self.feed_si(pid, header, payload, duplicate, t);

        // Also CRC-check completed PAT/PMT sections via the si_reassemblies
        // map (these share the same PID). PAT and PMT already have their own
        // reassemblers above — the si_reassemblies entries for those PIDs are
        // not fed again. CRC checking for PAT/PMT is done inside
        // check_crc_and_process_pat / check_crc_and_process_pmt.

        // ── Step 9: PID_error — update last_seen for referenced PIDs ─────
        if let Some(tracking) = self.es_trackings.get_mut(&pid) {
            tracking.timer.refresh(t);
            self.note_timeout_at(t, self.config.pid_error_period);
        }

        // ── 2.3a / 2.3b: PCR checks (Table 5.0b indicators 2.3a, 2.3b) ──
        if let Some(Ok(af)) = packet.adaptation_field()
            && let Some(pcr) = af.pcr
        {
            // A value off the 27 MHz clock (9-bit extension 300..=511) names no
            // time on the PCR clock; as on 101 290 indicator 2.1's error path,
            // the packet is not measured rather than folded in.
            if let Ok(clock) = pcr.to_clock27() {
                let stc90 = self
                    .pcr90_unwrapper
                    .unwrap(clock.ticks() / PTS_TICKS_PER_SEC.div_ceil(PCR_EXTENSION_DIVISOR));
                self.last_stc90 = Some(stc90);
                self.check_pcr(pid, clock, af.discontinuity_indicator, t);
            }
        } else {
            self.check_pcr_silence(pid, t);
        }

        // ── 2.5: PTS check (Table 5.0b indicator 2.5) ───────────────────
        if header.pusi
            && header.scrambling == ScramblingControl::NotScrambled
            && self.es_trackings.contains_key(&pid)
            && header.has_payload()
            && let Some(payload) = packet.payload
        {
            self.check_pts(pid, payload, t);
        }

        // ── 3.4: Unreferenced_PID bookkeeping ───────────────────────────
        if pid != PID_NULL {
            self.track_unreferenced_pid(pid, t);
        }

        // ── T-STD buffer model (3.3, 3.9, 3.10) ─────────────────────────
        // ts_packet is a raw 188-byte (or larger) TS packet.
        self.process_tstd(header, ts_packet, t);
        self.drive_main_tstd(pid, header.pusi, payload, t);

        // ── Presence-timeout evaluation (1.3.a, 1.5.a, 1.6, 3.4) ────────
        // ── EIT P/F pairing evaluation (3.6.c) ──────────────────────────
        #[cfg(test)]
        if self.use_oracle_sweeps {
            self.oracle_check_presence_timeouts(t);
            self.oracle_check_eit_pf_pairs(t);
        } else {
            self.check_timeouts(t);
        }
        #[cfg(not(test))]
        self.check_timeouts(t);

        &self.events
    }

    fn update_sync_state(&mut self, sync_ok: bool, t: Duration) {
        // ── Step 3: Sync hysteresis state machine (1.1) ──────────────────
        if sync_ok {
            self.good_run = self.good_run.saturating_add(1);
            self.bad_run = 0;
            if !self.in_sync && self.good_run >= self.config.sync_acquire_packets {
                self.in_sync = true;
            }
        } else {
            self.bad_run = self.bad_run.saturating_add(1);
            self.good_run = 0;
            if self.in_sync && self.bad_run >= self.config.sync_loss_packets {
                self.in_sync = false;
                self.emit(
                    Indicator::TsSyncLoss,
                    None,
                    t,
                    "sync lost after hysteresis threshold",
                );
            }
        }
    }

    fn check_scrambling(&mut self, pid: Pid, header: &TsHeader, t: Duration) {
        // ── Step 7: PAT_error_2 — scrambling check (1.3.a) ──────────────
        if pid == PID_PAT && header.scrambling != ScramblingControl::NotScrambled {
            self.emit(
                Indicator::PatError2,
                Some(PID_PAT),
                t,
                format!(
                    "scrambling_control_field != 00 on PID 0x0000 (got {})",
                    header.scrambling
                ),
            );
        }

        // ── Step 8: PMT_error_2 — scrambling check (1.5.a) ──────────────
        if self.pmt_trackings.contains_key(&pid)
            && header.scrambling != ScramblingControl::NotScrambled
        {
            self.emit(
                Indicator::PmtError2,
                Some(pid),
                t,
                format!("scrambling_control_field != 00 on program_map_PID 0x{pid:04X}"),
            );
        }

        // ── 2.6 CAT_error — scrambled packet with no CAT (Table 5.0b 2.6)
        //
        // At stream start, scrambled packets may arrive before a CAT section
        // has been acquired; this check fires once in that case. It re-arms
        // (see `check_cat_table_id`) when a CAT later appears, so the error is
        // re-detectable after a CAT section is seen.
        if header.scrambling != ScramblingControl::NotScrambled
            && !self.cat_seen
            && !self.scrambled_without_cat_reported
        {
            self.scrambled_without_cat_reported = true;
            self.emit(
                Indicator::CatError,
                Some(pid),
                t,
                format!("scrambled packet on PID 0x{pid:04X} but no CAT seen on PID 0x0001"),
            );
        }
    }

    fn feed_pat(
        &mut self,
        pid: Pid,
        header: &TsHeader,
        payload: Option<&[u8]>,
        duplicate: bool,
        t: Duration,
    ) {
        if pid == PID_PAT && header.has_payload() {
            if let Some(payload) = payload {
                // TBsys (indicator 3.3) is fed per TS packet, as bytes
                // physically arrive — not once with the whole section's
                // length once it has fully reassembled (issue #1035).
                self.feed_tbsys_bytes(payload.len() as u64, pid, t);
                if !duplicate {
                    self.pat_reassembler.feed(payload, header.pusi);
                }
            }
            // W-CONF-1 (#1096): 1.3.a checks *section* presence, so the timer
            // is refreshed only by a completed CRC-valid table_id 0x00 section
            // (see check_crc_and_process_pat), never by payload arrival.
            while let Some(section_bytes) = self.pat_reassembler.pop_section() {
                self.check_crc_and_process_pat(&section_bytes, pid, t);
            }
        }
    }

    fn feed_pmt(
        &mut self,
        pid: Pid,
        header: &TsHeader,
        payload: Option<&[u8]>,
        duplicate: bool,
        t: Duration,
    ) {
        if self.pmt_trackings.contains_key(&pid) && header.has_payload() {
            if let Some(payload) = payload {
                // TBsys (indicator 3.3) is fed per TS packet, as bytes
                // physically arrive — not once with the whole section's
                // length once it has fully reassembled (issue #1035).
                self.feed_tbsys_bytes(payload.len() as u64, pid, t);
                if !duplicate && let Some(tracking) = self.pmt_trackings.get_mut(&pid) {
                    tracking.reassembler.feed(payload, header.pusi);
                }
            }
            let sections: Vec<_> = if let Some(tracking) = self.pmt_trackings.get_mut(&pid) {
                core::iter::from_fn(|| tracking.reassembler.pop_section()).collect()
            } else {
                Vec::new()
            };
            for section_bytes in &sections {
                self.check_crc_and_process_pmt(section_bytes, pid, t);
            }
        }
    }

    fn feed_si(
        &mut self,
        pid: Pid,
        header: &TsHeader,
        payload: Option<&[u8]>,
        duplicate: bool,
        t: Duration,
    ) {
        if pid != PID_PAT
            && !self.pmt_trackings.contains_key(&pid)
            && self.si_reassemblies.contains_key(&pid)
            && header.has_payload()
        {
            if let Some(payload) = payload {
                // TBsys (indicator 3.3) is fed per TS packet, as bytes
                // physically arrive — not once with the whole section's
                // length once it has fully reassembled (issue #1035) — and
                // only for PSI (H.222.0 §2.4.2.1: "system information for
                // the program being decoded"). Of the well-known SI PIDs
                // reaching this branch only CAT and NIT are PSI; SDT/BAT,
                // EIT, RST and TDT/TOT are DVB SI (EN 300 468) the T-STD
                // does not model, and a real multiplex bursts EIT packets
                // back-to-back far faster than 1 Mbit/s (#1035).
                if pid == PID_CAT || pid == PID_NIT {
                    self.feed_tbsys_bytes(payload.len() as u64, pid, t);
                }
                if !duplicate && let Some(si_ra) = self.si_reassemblies.get_mut(&pid) {
                    si_ra.reassembler.feed(payload, header.pusi);
                }
            }
            let sections: Vec<_> = if let Some(si_ra) = self.si_reassemblies.get_mut(&pid) {
                core::iter::from_fn(|| si_ra.reassembler.pop_section()).collect()
            } else {
                Vec::new()
            };
            for section_bytes in &sections {
                let Ok(section) = Section::parse(section_bytes) else {
                    continue;
                };
                let crc = section.validate_crc();
                self.check_crc_for_si(section.table_id, &crc, pid, t);
                self.check_cat_table_id(&section, pid, t);
                self.check_nit_table_id(&section, pid, t);
                self.check_sdt_table_id(&section, pid, t);
                self.check_eit_table_id(&section, pid, t);
                self.check_rst_table_id(&section, pid, t);
                self.check_tdt_table_id(&section, pid, t);
                if crc.is_err() {
                    continue;
                }
                self.update_si_repetition(&section, t);
                self.check_si_min_gap(&section, pid, t);
                self.check_si_other_section(&section, pid, t);
                self.track_eit_pf_pair(section_bytes, t);
            }
        }
    }

    /// Diagnostic counters.
    pub fn stats(&self) -> Stats {
        Stats {
            in_sync: self.in_sync,
            ..self.stats
        }
    }

    /// Accumulated per-indicator event counts.
    #[must_use]
    pub fn indicator_counts(&self) -> alloc::vec::Vec<IndicatorCount> {
        self.indicator_counts.values().cloned().collect()
    }

    /// Whether `pid` is the `PCR_PID` the latest PMT of any currently
    /// PAT-referenced program declares (ISO/IEC 13818-1 §2.4.4.9). Empty
    /// until a PMT has been parsed; a program whose PMT signals the null PID,
    /// or whose program disappears from the PAT, declares nothing.
    ///
    /// Lets a consumer of this monitor that exports per-PCR-PID derived
    /// series (a drift gauge, say) restrict them to the PIDs the stream
    /// actually designates, rather than every PID that happens to carry a
    /// PCR field.
    #[must_use]
    pub fn declares_pcr_pid(&self, pid: Pid) -> bool {
        self.declared_pcr_pids
            .values()
            .any(|&declared| declared == pid)
    }

    /// Register the elementary streams of a CRC-valid PMT with the H.222.0
    /// §2.4.2 main-buffer model, using only typed `dvb-si` descriptors.
    fn configure_main_tstd(&mut self, pmt: &dvb_si::tables::pmt::PmtSection<'_>, t: Duration) {
        use dvb_si::descriptors::any::AnyDescriptor;
        use dvb_si::tables::pmt::StreamType;

        for stream in &pmt.streams {
            let pid = stream.elementary_pid;
            if self.tstd_streams.contains(&pid) {
                continue;
            }
            let coding = match stream.stream_type {
                StreamType::Mpeg2Video => Some(tstd_model::VideoCoding::Mpeg2),
                StreamType::H264 | StreamType::AdditionalViewH264 => {
                    Some(tstd_model::VideoCoding::Avc)
                }
                StreamType::Hevc
                | StreamType::HevcTemporalSubset
                | StreamType::HevcAnnexG
                | StreamType::HevcAnnexGTemporal
                | StreamType::HevcAnnexH
                | StreamType::HevcAnnexHTemporal => Some(tstd_model::VideoCoding::Hevc),
                StreamType::Vvc | StreamType::VvcTemporalSubset => {
                    Some(tstd_model::VideoCoding::Vvc)
                }
                _ => None,
            };
            let mut config =
                tstd_model::StreamConfig::new(pid, coding).with_levels(self.config.tstd_levels);
            if let Some(rate) = self.config.tstd_stream_rate_bps {
                config = config.with_rate_bps(rate);
            }
            if matches!(stream.stream_type, StreamType::AacAdts) {
                config = config.with_adts_channels(ADTS_STEREO_CHANNELS);
                self.tstd_adts_pids.insert(pid);
            }
            for descriptor in stream.es_info.iter().flatten() {
                match descriptor {
                    AnyDescriptor::Std(std) => {
                        config = config.with_std_descriptor(std.leak_valid_flag);
                    }
                    AnyDescriptor::MultiplexBuffer(multiplex) => {
                        config = config.with_mb_size(u64::from(multiplex.mb_buffer_size));
                    }
                    AnyDescriptor::AvcTimingAndHrd(hrd) if hrd.hrd_management_valid_flag => {
                        config = config.with_hrd_management();
                    }
                    _ => {}
                }
            }
            self.main_tstd.add_stream(config, t);
            self.tstd_streams.insert(pid);
        }
    }

    /// Feed one TS packet's payload through the H.222.0 main-buffer model and
    /// surface its typed findings through the monitor's event output.
    fn drive_main_tstd(&mut self, pid: Pid, pusi: bool, payload: Option<&[u8]>, t: Duration) {
        if let Some(rate) = self.config.tstd_transport_rate {
            self.main_tstd.set_transport_rate(rate);
        } else if let Some(first) = self.transport_first {
            let elapsed = t.saturating_sub(first);
            if !elapsed.is_zero() {
                let micros = elapsed.as_micros().min(u64::MAX as u128).max(1) as u64;
                let rate = self.transport_bytes.saturating_mul(MICROS_PER_SEC) / micros;
                self.main_tstd.set_transport_rate(rate);
            }
        } else {
            self.transport_first = Some(t);
        }
        self.transport_bytes = self
            .transport_bytes
            .saturating_add(mpeg_ts::ts::TS_PACKET_SIZE as u64);

        if pid.value() <= PID_SYSTEM_MAX || self.pmt_trackings.contains_key(&pid) {
            if let Some(payload) = payload {
                self.main_tstd.feed_system(payload.len() as u64, t);
            }
        } else if self.tstd_streams.contains(&pid)
            && let Some(payload) = payload
        {
            self.note_pes_for_tstd(pid, pusi, payload, t);
            self.main_tstd.feed_es(pid, payload.len() as u64, t);
            *self.pending_received_bytes.entry(pid).or_insert(0) += payload.len() as u64;
        }
        let second = t.as_secs();
        if self.last_mbn_empty_check.is_none_or(|last| second > last) {
            self.last_mbn_empty_check = Some(second);
            for stream_pid in self.tstd_streams.clone() {
                self.main_tstd.check_mbn_empty(stream_pid, t);
            }
        }
        self.collect_main_tstd_events(t);
    }

    /// Record a PES access unit's payload size and decode time for the
    /// H.222.0 §2.4.2.4 "Removal of access units" rule. PES header bytes are
    /// excluded; they are discarded on the MBn -> EBn transfer.
    fn note_pes_for_tstd(&mut self, pid: Pid, pusi: bool, payload: &[u8], t: Duration) {
        if !pusi || !mpeg_pes::PesPacket::announces_pts(payload) {
            return;
        }
        let Ok((pes, _)) = mpeg_pes::PesPacket::parse_unit(payload) else {
            return;
        };
        let Some(header) = pes.header.as_ref() else {
            return;
        };
        let Some(ticks) = header
            .dts
            .map(|value| value.ticks())
            .or_else(|| header.pts.map(|value| value.ticks()))
        else {
            return;
        };
        let header_bytes = payload.len().saturating_sub(pes.payload.len());
        let declared = if payload.len() >= PES_HEADER_LENGTH_BYTES {
            usize::from(u16::from_be_bytes([
                payload[PES_LENGTH_OFFSET],
                payload[PES_LENGTH_OFFSET + 1],
            ]))
        } else {
            0
        };
        // An access unit's DTS removes the whole coded AU, including bytes
        // that have not arrived yet; that is what makes starvation visible
        // as EBn/Bn underflow (§2.4.2.7).
        let payload_bytes =
            declared.saturating_sub(header_bytes.saturating_sub(PES_HEADER_LENGTH_BYTES)) as u64;
        let unwrapped = self
            .dts_unwrappers
            .entry(pid)
            .or_insert_with(|| Unwrapper::new(MODULUS_33))
            .unwrap(ticks);
        let decode_at = if let Some((origin_ticks, origin_at)) = self.dts_origin.get(&pid).copied()
        {
            let delta = unwrapped.saturating_sub(origin_ticks);
            if delta >= 0 {
                origin_at.saturating_add(Duration::from_micros(
                    (delta as u128 * u128::from(MICROS_PER_SEC) / u128::from(PTS_TICKS_PER_SEC)) as u64,
                ))
            } else {
                origin_at.saturating_sub(Duration::from_micros(
                    ((-delta) as u128 * u128::from(MICROS_PER_SEC) / u128::from(PTS_TICKS_PER_SEC)) as u64,
                ))
            }
        } else {
            // The PCR supplies the 33-bit clock wrap/unroll; the first
            // coded decode time is aligned to the caller's first arrival
            // time so later DTS deltas, not PCR lead, drive removals.
            let _ = self.last_stc90;
            let arrival_micros = self.config.tstd_transport_rate.map_or(0, |rate| {
                (u128::from(payload_bytes) * u128::from(MICROS_PER_SEC) / u128::from(rate.max(1)))
                    as u64
            });
            let origin_at = t.saturating_add(Duration::from_micros(arrival_micros));
            self.dts_origin.insert(pid, (unwrapped, origin_at));
            origin_at
        };
        let received = core::mem::take(self.pending_received_bytes.entry(pid).or_default());
        let au_bytes = if self.tstd_adts_pids.contains(&pid) {
            payload_bytes
        } else {
            // MPEG-1/2 audio PES packets commonly carry several access
            // units; without an audio frame parser only the bytes actually
            // received can be removed without inventing an AU boundary.
            received
        };
        if let (Some(previous_bytes), Some(previous_at)) = (
            self.pending_au_bytes.insert(pid, au_bytes),
            self.pending_decode_at.insert(pid, decode_at),
        ) {
            self.main_tstd
                .remove_access_unit(pid, previous_bytes, previous_at);
            self.collect_main_tstd_events(t);
        }
    }

    fn collect_main_tstd_events(&mut self, t: Duration) {
        if !self.config.tstd_reporting {
            self.main_tstd.take_events();
            return;
        }
        for finding in self.main_tstd.take_events() {
            let detail = alloc::format!("{:?}", finding);
            let indicator = match &finding {
                tstd_model::Event::Overflow { .. } | tstd_model::Event::Underflow { .. } => {
                    Indicator::BufferError
                }
                _ => Indicator::TstdEvent,
            };
            let pid = match &finding {
                tstd_model::Event::Overflow { pid, .. }
                | tstd_model::Event::Underflow { pid, .. }
                | tstd_model::Event::NotEmptied { pid, .. }
                | tstd_model::Event::DataDelay { pid, .. }
                | tstd_model::Event::Unmodelled { pid, .. } => *pid,
            };
            if matches!(finding, tstd_model::Event::Unmodelled { .. })
                && !self.tstd_reported.insert(pid)
            {
                continue;
            }
            self.emit(indicator, Some(pid), t, detail);
            if let Some(event) = self.events.last_mut() {
                event.tstd = Some(finding);
            }
        }
    }

    // ── Internal helpers ──────────────────────────────────────────────────

    fn emit(
        &mut self,
        indicator: Indicator,
        pid: Option<Pid>,
        at: Duration,
        detail: impl Into<String>,
    ) {
        let event = ConformanceEvent {
            indicator,
            priority: indicator.priority(),
            pid,
            at,
            detail: detail.into(),
            tstd: None,
        };
        self.stats.events += 1;
        self.events.push(event);
        let entry = self
            .indicator_counts
            .entry(indicator.name())
            .or_insert_with(|| IndicatorCount {
                indicator: indicator.name(),
                priority: indicator.priority().name(),
                clause: indicator.clause(),
                count: 0,
            });
        entry.count += 1;
    }

    /// Continuity_count_error (1.4) check.
    fn check_cc(
        &mut self,
        pid: Pid,
        cc: ContinuityCounter,
        has_payload: bool,
        t: Duration,
        raw: &[u8],
        discontinuity: bool,
    ) -> bool {
        use rules::CcVerdict;

        let verdict = self.cc_tracker.observe(
            pid,
            rules::CcObservation::new(cc.value(), has_payload, discontinuity, raw),
        );
        let (error, duplicate) = match verdict {
            CcVerdict::CountAdvanced => (false, false),
            CcVerdict::CountDuplicate => (false, true),
            CcVerdict::IllegalThirdRepeat { .. } => (true, true),
            CcVerdict::CountMismatch { .. } | CcVerdict::AdaptationOnlyIncremented { .. } => {
                (true, false)
            }
        };
        if error {
            self.emit(
                Indicator::ContinuityCountError,
                Some(pid),
                t,
                format!("continuity counter fault on PID 0x{pid:04X} ({verdict})"),
            );
        }
        duplicate
    }

    /// CRC-check a completed section and, if on PID_PAT, process it.
    fn check_crc_and_process_pat(&mut self, section_bytes: &[u8], pid: Pid, t: Duration) {
        let Ok(section) = Section::parse(section_bytes) else {
            return;
        };
        let crc = section.validate_crc();
        // 2.2: CRC check on PAT section.
        self.report_crc(section.table_id, &crc, pid, t);
        let crc_valid = crc.is_ok();

        // 1.3.a (W-CONF-1, #1096): the presence timer is armed/refreshed only
        // by a *completed and CRC-valid* table_id 0x00 section. Sections that
        // never complete, or that complete with a CRC mismatch, are exactly
        // the condition the indicator is for — a decoder that cannot acquire
        // the PAT cannot decode the service at all — so they must leave the
        // timer counting.
        if crc_valid && section.table_id == PAT_TABLE_ID {
            self.pat_timer.refresh(t);
            self.note_timeout_at(t, self.config.pat_max_interval);
        }

        if crc_valid {
            self.process_pat_section(section_bytes, t);
        }
    }

    /// CRC-check a completed section and, if on a PMT PID, process it.
    fn check_crc_and_process_pmt(&mut self, section_bytes: &[u8], pid: Pid, t: Duration) {
        let Ok(section) = Section::parse(section_bytes) else {
            return;
        };
        let crc = section.validate_crc();
        // 2.2: CRC check on PMT section.
        self.report_crc(section.table_id, &crc, pid, t);
        let crc_valid = crc.is_ok();

        // 1.5.a (W-CONF-1, #1096): presence is a completed, CRC-valid
        // table_id 0x02 section. Sections that never complete, that fail CRC,
        // or that carry a different table_id on a program_map_PID must leave
        // the timer counting — otherwise 1.5.a never fires on a stream whose
        // PMT no decoder can actually acquire.
        if crc_valid
            && section.table_id == dvb_si::tables::pmt::TABLE_ID
            && let Some(tracking) = self.pmt_trackings.get_mut(&pid)
        {
            tracking.timer.refresh(t);
            self.note_timeout_at(t, self.config.pmt_max_interval);
        }

        if crc_valid {
            self.process_pmt_section(section_bytes, pid, t);
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.2 — CRC_error.
    ///
    /// On any tracked PID, if a completed long-form section has a CRC
    /// mismatch, emit `CrcError`. TBsys `Buffer_error` tracking (indicator
    /// 3.3) is fed separately, per TS packet, not here — see
    /// [`feed_tbsys_bytes`](Self::feed_tbsys_bytes).
    fn report_crc(
        &mut self,
        table_id: u8,
        crc: &Result<(), mpeg_ts::error::Error>,
        pid: Pid,
        t: Duration,
    ) {
        // validate_crc returns Ok for short-form sections (no CRC to check).
        if let Err(mpeg_ts::error::Error::CrcMismatch(..)) = crc {
            self.emit(
                Indicator::CrcError,
                Some(pid),
                t,
                format!(
                    "CRC-32 mismatch on PID 0x{:04X} (table_id 0x{:02X})",
                    pid, table_id
                ),
            );
        }
    }

    /// Feed one TS packet's payload byte count into TBsys and check for
    /// overflow.
    ///
    /// TBsys (ISO/IEC 13818-1 §2.4.2.3): 512-byte transport buffer for system
    /// information. Receives PSI/SI payload bytes from the well-known SI/PSI
    /// PIDs *as each TS packet carrying them arrives* — a section spans many
    /// packets, and TBsys must drain between them, not receive the whole
    /// section's length in one instant (issue #1035). Drains at 1 Mbit/s
    /// (125 000 bytes/s). Overflow fires Buffer_error (3.3).
    fn feed_tbsys_bytes(&mut self, n_bytes: u64, pid: Pid, t: Duration) {
        self.tstd.drain_tb_sys(t);

        // A new overflow episode may be reported once the buffer has fully
        // drained (latched per buffer, like 3.9/3.10 below): a burst that
        // keeps it full must not flood one event per packet.
        if self.tstd.tb_sys.occupancy() == 0 {
            self.tstd.tb_sys_overflow_reported = false;
        }

        // Check if adding this packet's payload bytes would overflow TBsys.
        // TBsys has 512 bytes capacity at 1 Mbit/s drain. Checked (and fed)
        // per TS packet, not per whole reassembled section: the bytes of a
        // long section physically arrive one 184-byte payload at a time,
        // draining continuously in between (H.222.0 §2.4.2.3) — feeding the
        // full section length in one instant would flag `Buffer_error` on
        // any legally-paced section over 512 bytes, which every long-form
        // SDT/NIT/EIT section routinely is.
        if self.tstd.tb_sys.would_overflow(n_bytes, t) && !self.tstd.tb_sys_overflow_reported {
            self.tstd.tb_sys_overflow_reported = true;
            self.emit(
                Indicator::BufferError,
                Some(pid),
                t,
                format!(
                    "TBsys overflow on PID 0x{pid:04X}: {n_bytes} bytes exceeds {} byte capacity at 1 Mbit/s drain",
                    tstd::TB_SYS_SIZE,
                ),
            );
        }

        let _overflow = self.tstd.tb_sys.feed(n_bytes, t);

        // Indicator 3.9: TBsys empty at least once per second?
        if self.tstd.tb_sys.check_empty_interval(t) && !self.tstd.tb_sys_empty_reported {
            self.tstd.tb_sys_empty_reported = true;
            self.emit(
                Indicator::EmptyBufferError,
                Some(pid),
                t,
                format!(
                    "TBsys not empty in the last {} s",
                    tstd::TB_SYS_EMPTY_INTERVAL_SECS
                ),
            );
        }

        // Indicator 3.10: TBsys data delay > 1 s?
        if let Some(delay) = self.tstd.tb_sys.delay_secs(t)
            && delay > tstd::DATA_DELAY_LIMIT_SECS as f64
        {
            self.emit(
                Indicator::DataDelayError,
                Some(pid),
                t,
                format!(
                    "TBsys data delay {delay:.2} s exceeds {} s on PID 0x{pid:04X}",
                    tstd::DATA_DELAY_LIMIT_SECS,
                ),
            );
        }
    }

    /// CRC-check for SI PIDs that are not PAT/PMT (handled via si_reassemblies).
    fn check_crc_for_si(
        &mut self,
        table_id: u8,
        crc: &Result<(), mpeg_ts::error::Error>,
        pid: Pid,
        t: Duration,
    ) {
        self.report_crc(table_id, crc, pid, t);
    }

    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.6 — CAT_error, condition 1:
    /// section with `table_id != 0x01` on PID_CAT.
    fn check_cat_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_CAT {
            return;
        }
        if section.table_id == CAT_TABLE_ID {
            // Valid CAT section — mark as seen.
            self.cat_seen = true;
            // Re-arm the "scrambled without CAT" check so that if a CAT was
            // previously absent and then appears, the check resets.
            self.scrambled_without_cat_reported = false;
        } else {
            self.emit(
                Indicator::CatError,
                Some(PID_CAT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0001 (expected 0x01 for CAT)",
                    section.table_id
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.1 — NIT_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.1: allowed table_ids on
    /// PID 0x0010 are NIT_actual (0x40), NIT_other (0x41), stuffing/ST
    /// (0x72). The absence dimension (NIT_actual missing for the
    /// EN 300 468 §5.1.4 repetition interval) is raised from the shared 3.2
    /// SI timer in `check_presence_timeouts`.
    fn check_nit_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_NIT {
            return;
        }
        let allowed = section.table_id == NIT_ACTUAL_TABLE_ID
            || section.table_id == NIT_OTHER_TABLE_ID
            || section.table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::NitError,
                Some(PID_NIT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0010 (expected NIT_actual/NIT_other/ST)",
                    section.table_id
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.5 — SDT_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.5: allowed table_ids on
    /// PID 0x0011 are SDT_actual (0x42), SDT_other (0x46), BAT (0x4A),
    /// stuffing/ST (0x72). The absence dimension (SDT_actual missing) is
    /// raised from the shared 3.2 SI timer in `check_presence_timeouts`.
    fn check_sdt_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_SDT_BAT {
            return;
        }
        let allowed = section.table_id == SDT_ACTUAL_TABLE_ID
            || section.table_id == SDT_OTHER_TABLE_ID
            || section.table_id == BAT_TABLE_ID
            || section.table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::SdtError,
                Some(PID_SDT_BAT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0011 (expected SDT_actual/SDT_other/BAT/ST)",
                    section.table_id
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.6 — EIT_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.6: allowed table_ids on
    /// PID 0x0012 are EIT P/F actual (0x4E), EIT P/F other (0x4F), EIT
    /// schedule actual (0x50..=0x5F), EIT schedule other (0x60..=0x6F),
    /// stuffing/ST (0x72). The absence dimension (EIT P/F actual missing) is
    /// raised from the shared 3.2 SI timer in `check_presence_timeouts`.
    fn check_eit_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_EIT {
            return;
        }
        let table_id = section.table_id;
        let allowed = table_id == EIT_PF_ACTUAL_TABLE_ID
            || table_id == EIT_PF_OTHER_TABLE_ID
            || (dvb_si::tables::eit::TABLE_ID_SCHEDULE_ACTUAL_FIRST
                ..=dvb_si::tables::eit::TABLE_ID_SCHEDULE_ACTUAL_LAST)
                .contains(&table_id)
            || (dvb_si::tables::eit::TABLE_ID_SCHEDULE_OTHER_FIRST
                ..=dvb_si::tables::eit::TABLE_ID_SCHEDULE_OTHER_LAST)
                .contains(&table_id)
            || table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::EitError,
                Some(PID_EIT),
                t,
                format!(
                    "section with table_id 0x{table_id:02X} on PID 0x0012 (expected EIT P/F or schedule range or ST)"
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.7 — RST_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.7: allowed table_ids on
    /// PID 0x0013 are RST (0x71), stuffing/ST (0x72). RST has no documented
    /// absence threshold in Table 5.0c, so there is no presence dimension.
    fn check_rst_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_RST {
            return;
        }
        let allowed = section.table_id == RST_TABLE_ID || section.table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::RstError,
                Some(PID_RST),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0013 (expected RST/ST)",
                    section.table_id
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.8 — TDT_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.8: allowed table_ids on
    /// PID 0x0014 are TDT (0x70), stuffing/ST (0x72), TOT (0x73). The
    /// absence dimension (TDT missing) is raised from the shared 3.2 SI
    /// timer in `check_presence_timeouts`.
    fn check_tdt_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_TDT_TOT {
            return;
        }
        let allowed = section.table_id == TDT_TABLE_ID
            || section.table_id == TOT_TABLE_ID
            || section.table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::TdtError,
                Some(PID_TDT_TOT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0014 (expected TDT/TOT/ST)",
                    section.table_id
                ),
            );
        }
    }

    /// Whether `pid` is (currently) part of the TR 101 290 v1.4.1 Table 5.0c
    /// indicator 3.4 referenced set: PAT, CAT, well-known SI PIDs (NIT/
    /// SDT-BAT/EIT/RST/TDT-TOT), the null PID, the reserved-for-future-use
    /// range, PMT_PIDs referenced by the PAT, and ES/PCR PIDs referenced by
    /// a PMT.
    ///
    /// Not tracked: CAT-referenced EMM PIDs (this monitor does not decode CA
    /// descriptors) and PIDs "user defined as private data streams" (the
    /// spec's own carve-out — not distinguishable from the wire alone). Both
    /// are documented limitations; see the crate `//!` and README.
    fn is_referenced_or_reserved_pid(&self, pid: Pid) -> bool {
        pid == PID_PAT
            || pid == PID_CAT
            || pid == PID_NIT
            || pid == PID_SDT_BAT
            || pid == PID_EIT
            || pid == PID_RST
            || pid == PID_TDT_TOT
            || pid == PID_NULL
            || (RESERVED_PID_MIN..=RESERVED_PID_MAX).contains(&pid.value())
            || self.pmt_trackings.contains_key(&pid)
            || self.es_trackings.contains_key(&pid)
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.4 — Unreferenced_PID
    /// bookkeeping. Records the first-seen time of a PID that is not
    /// (currently) part of the referenced set. If the PID is already
    /// referenced, drops any stale tracking entry. Absence-timeout
    /// evaluation happens in `check_presence_timeouts`; a PID that later
    /// becomes referenced (see `process_pat_section` / `process_pmt_section`)
    /// has its entry removed there.
    fn track_unreferenced_pid(&mut self, pid: Pid, t: Duration) {
        if self.is_referenced_or_reserved_pid(pid) {
            self.unreferenced_pid_timers.remove(&pid);
            return;
        }
        self.unreferenced_pid_timers
            .entry(pid)
            .or_insert_with(|| UnreferencedPidTracking {
                first_seen: t,
                reported: false,
            });
        self.note_timeout_at(t, self.config.unreferenced_pid_period);
    }

    /// Process a completed section on PID_PAT.
    fn process_pat_section(&mut self, section_bytes: &[u8], t: Duration) {
        let section = match Section::parse(section_bytes) {
            Ok(s) => s,
            Err(_) => return,
        };

        // 1.3.a: section with table_id other than 0x00 found on PID 0x0000.
        if section.table_id != PAT_TABLE_ID {
            // The wrong-table_id condition is reported per section. The
            // presence timer is deliberately *not* refreshed: this is not a
            // table_id 0x00 section, so 1.3.a's presence condition is also
            // unmet (W-CONF-1, #1096).
            self.emit(
                Indicator::PatError2,
                Some(PID_PAT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0000 (expected 0x00)",
                    section.table_id
                ),
            );
            return;
        }

        let pat = match PatSection::parse(section_bytes) {
            Ok(p) => p,
            Err(_) => return,
        };

        // Discover program_map_PIDs and track exactly the ones this PAT
        // version references.
        //
        // W-CONF-2 (#1096): the referenced set is *rebuilt* from every new PAT
        // version rather than only grown. A new version that removes a
        // programme used to leave its program_map_PID tracked forever, so
        // 1.5.a (PMT_error_2) kept firing for a PID the current lineup no
        // longer references, and 3.4 (Unreferenced_PID) never fired for that
        // PID because it still looked referenced. Lineup changes are routine
        // (regional opt-outs, event channels).
        let referenced: BTreeSet<Pid> = pat.programmes().map(|entry| entry.pid).collect();
        let stale: Vec<Pid> = self
            .pmt_trackings
            .keys()
            .copied()
            .filter(|pmt_pid| !referenced.contains(pmt_pid))
            .collect();
        for pmt_pid in stale {
            self.pmt_trackings.remove(&pmt_pid);
            self.declared_pcr_pids.remove(&pmt_pid);
            // The PID is no longer referenced, so it becomes a candidate for
            // 3.4 Unreferenced_PID again if it keeps arriving.
            self.unreferenced_pid_timers
                .entry(pmt_pid)
                .or_insert_with(|| UnreferencedPidTracking {
                    first_seen: t,
                    reported: false,
                });
            self.note_timeout_at(t, self.config.unreferenced_pid_period);
        }

        for entry in pat.programmes() {
            let pmt_pid = entry.pid;
            let is_new_pmt = !self.pmt_trackings.contains_key(&pmt_pid);
            self.pmt_trackings.entry(pmt_pid).or_insert_with(|| {
                // 1.5.a's absence window for a freshly discovered
                // program_map_PID runs from this discovery, not from zero
                // on the caller clock (W-CONF-4, #1096).
                let mut timer = PresenceTimer::unarmed();
                timer.anchor(t);
                PmtTracking {
                    timer,
                    reassembler: SectionReassembler::default(),
                }
            });
            if is_new_pmt {
                self.note_timeout_at(t, self.config.pmt_max_interval);
            }
            // 3.4: a program_map_PID is now referenced — it is no longer an
            // Unreferenced_PID candidate even if its own packets have not
            // been observed yet.
            self.unreferenced_pid_timers.remove(&pmt_pid);
        }
    }

    /// Process a completed section on a program_map_PID.
    fn process_pmt_section(&mut self, section_bytes: &[u8], pid: Pid, t: Duration) {
        let section = match Section::parse(section_bytes) {
            Ok(s) => s,
            Err(_) => return,
        };

        // A wrong table_id on a program_map_PID is not 1.5.a's concern (that
        // indicator only checks presence and scrambling of table_id 0x02
        // sections), so it is skipped here. 1.5.a presence is refreshed in
        // check_crc_and_process_pmt, for a completed CRC-valid table_id 0x02
        // section only (W-CONF-1, #1096).
        let pmt_table_id: u8 = dvb_si::tables::pmt::TABLE_ID;
        if section.table_id != pmt_table_id {
            return;
        }

        let pmt = match PmtSection::parse(section_bytes) {
            Ok(p) => p,
            Err(_) => return,
        };
        self.configure_main_tstd(&pmt, t);

        // The referenced PID set is *rebuilt* from every new PMT version
        // (W-CONF-2, #1096): a version that drops or moves an ES PID must stop
        // tracking it, otherwise 1.6 (PID_error) keeps firing for a PID the
        // current lineup no longer references and 3.4 (Unreferenced_PID) never
        // fires for it.
        let mut referenced: BTreeSet<Pid> = BTreeSet::new();
        if pmt.pcr_pid != PID_NULL {
            referenced.insert(pmt.pcr_pid);
            self.declared_pcr_pids.insert(pid, pmt.pcr_pid);
        } else {
            self.declared_pcr_pids.remove(&pid);
        }
        for stream in &pmt.streams {
            referenced.insert(stream.elementary_pid);
        }
        let stale: Vec<Pid> = self
            .es_trackings
            .keys()
            .copied()
            .filter(|es_pid| !referenced.contains(es_pid))
            .collect();
        for es_pid in stale {
            // The PID is no longer referenced: drop the 1.6 tracking (otherwise
            // `is_referenced_or_reserved_pid` still sees it, so it can never be
            // classed 3.4 Unreferenced_PID), and make it a 3.4 candidate again
            // if it keeps arriving.
            self.es_trackings.remove(&es_pid);
            self.unreferenced_pid_timers
                .entry(es_pid)
                .or_insert_with(|| UnreferencedPidTracking {
                    first_seen: t,
                    reported: false,
                });
            self.note_timeout_at(t, self.config.unreferenced_pid_period);
        }

        for es_pid in referenced {
            if self.es_trackings.contains_key(&es_pid) {
                continue;
            }
            let mut timer = PresenceTimer::unarmed();
            // 1.6 measures absence from when the PID is first seen; a PID that
            // a PMT version has only just started to reference gets this one
            // anchor point (W-CONF-4, #1096).
            timer.anchor(t);
            self.note_timeout_at(t, self.config.pid_error_period);
            self.es_trackings.insert(es_pid, EsTracking { timer });
            // 3.4: an ES/PCR PID is now referenced by a PMT — no longer an
            // Unreferenced_PID candidate.
            self.unreferenced_pid_timers.remove(&es_pid);
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0b indicators 2.3a / 2.3b — PCR checks.
    fn check_pcr(&mut self, pid: Pid, pcr_27mhz: Clock27, discontinuity: bool, t: Duration) {
        let state = self.pcr_states.entry(pid).or_insert_with(|| PcrState {
            last_pcr_27mhz: Clock27::default(),
            last_pcr_time: Duration::ZERO,
            initialised: false,
            silence_reported: false,
        });

        if !state.initialised {
            state.last_pcr_27mhz = pcr_27mhz;
            state.last_pcr_time = t;
            state.initialised = true;
            return;
        }

        // Snapshot state for decision-making before any emit.
        let last_pcr_time = state.last_pcr_time;
        let last_pcr_27mhz = state.last_pcr_27mhz;

        // 2.3a: PCR_repetition_error — interval between consecutive PCR
        // values exceeds the configured limit.
        let rep_interval = t.saturating_sub(last_pcr_time);
        let should_emit_rep =
            rep_interval > self.config.pcr_repetition_limit && !state.silence_reported;

        // 2.3b: PCR_discontinuity_indicator_error — PCR delta exceeds 100 ms
        // without a signalled discontinuity.
        let delta_ms = last_pcr_27mhz.signed_distance_to(pcr_27mhz).unsigned_abs() * MILLIS_PER_SEC
            / CLOCK_27MHZ;
        let limit_ms = self.config.pcr_discontinuity_limit.as_millis() as u64;
        let should_emit_disc = rules::pcr_discontinuity_with_limit(
            last_pcr_27mhz.ticks(),
            pcr_27mhz.ticks(),
            discontinuity,
            self.config.pcr_discontinuity_limit,
        )
        .step_ticks()
        .is_some();

        if should_emit_rep {
            self.emit(
                Indicator::PcrRepetitionError,
                Some(pid),
                t,
                format!(
                    "PCR interval {} ms exceeds limit {} ms on PID 0x{:04X}",
                    rep_interval.as_millis(),
                    self.config.pcr_repetition_limit.as_millis(),
                    pid
                ),
            );
        }
        if should_emit_disc {
            self.emit(
                Indicator::PcrDiscontinuityError,
                Some(pid),
                t,
                format!(
                    "PCR delta {delta_ms} ms exceeds limit {limit_ms} ms on PID 0x{pid:04X} without discontinuity_indicator"
                ),
            );
        }

        let state = self.pcr_states.get_mut(&pid).unwrap();
        state.last_pcr_27mhz = pcr_27mhz;
        state.last_pcr_time = t;
        state.silence_reported = false;
    }

    /// 2.3a for a PCR PID that keeps sending packets but no longer carries a
    /// PCR: the repetition limit is judged at every packet of the PID, not
    /// only when the next PCR finally arrives.
    fn check_pcr_silence(&mut self, pid: Pid, t: Duration) {
        let limit = self.config.pcr_repetition_limit;
        let Some(state) = self.pcr_states.get_mut(&pid) else {
            return;
        };
        let interval = t.saturating_sub(state.last_pcr_time);
        if !state.initialised || state.silence_reported || interval <= limit {
            return;
        }
        state.silence_reported = true;
        self.emit(
            Indicator::PcrRepetitionError,
            Some(pid),
            t,
            format!(
                "no PCR for {} ms (limit {} ms) while PID 0x{pid:04X} keeps sending",
                interval.as_millis(),
                limit.as_millis(),
            ),
        );
    }

    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.5 — PTS_error.
    ///
    /// Peeks the PES header on an elementary-stream PID for PTS_DTS_flags.
    /// Only checks PIDs that have been "armed" by seeing at least one PTS.
    fn check_pts(&mut self, pid: Pid, payload: &[u8], t: Duration) {
        if !mpeg_pes::PesPacket::announces_pts(payload) {
            return;
        }

        let state = self.pts_states.entry(pid).or_insert_with(|| PtsState {
            last_pts_time: Duration::ZERO,
            armed: false,
        });

        if !state.armed {
            // First PTS on this PID — arm the check, no error yet.
            state.last_pts_time = t;
            state.armed = true;
            return;
        }

        // Snapshot state for decision-making before any emit.
        let last_pts_time = state.last_pts_time;
        let pts_interval = t.saturating_sub(last_pts_time);
        let should_emit = pts_interval > self.config.pts_repetition_limit;

        if should_emit {
            self.emit(
                Indicator::PtsError,
                Some(pid),
                t,
                format!(
                    "PTS interval {} ms exceeds limit {} ms on PID 0x{:04X}",
                    pts_interval.as_millis(),
                    self.config.pts_repetition_limit.as_millis(),
                    pid
                ),
            );
        }

        let state = self.pts_states.get_mut(&pid).unwrap();
        state.last_pts_time = t;
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.2 — update SI repetition timer
    /// when a completed section on a well-known SI PID matches one of the four
    /// tracked table_ids.
    fn update_si_repetition(&mut self, section: &Section<'_>, t: Duration) {
        let table_id = section.table_id;

        let is_tracked = table_id == NIT_ACTUAL_TABLE_ID
            || table_id == SDT_ACTUAL_TABLE_ID
            || table_id == EIT_PF_ACTUAL_TABLE_ID
            || table_id == TDT_TABLE_ID;

        if !is_tracked {
            return;
        }

        let timer = self
            .si_timers
            .entry(table_id)
            .or_insert_with(|| SiRepetitionTimer {
                last_seen: Duration::ZERO,
                reported: false,
                armed: false,
            });

        timer.last_seen = t;
        timer.reported = false;
        timer.armed = true;
        let limit = match table_id {
            NIT_ACTUAL_TABLE_ID => self.config.si_nit_interval,
            SDT_ACTUAL_TABLE_ID => self.config.si_sdt_interval,
            EIT_PF_ACTUAL_TABLE_ID => self.config.si_eit_pf_interval,
            TDT_TABLE_ID => self.config.si_tdt_interval,
            _ => Duration::ZERO,
        };
        self.note_timeout_at(t, limit);

        if table_id == EIT_PF_ACTUAL_TABLE_ID
            && let Some(timer) = self
                .eit_pf_section_timers
                .get_mut(usize::from(section.section_number))
        {
            timer.last_seen = t;
            timer.reported = false;
            timer.armed = true;
            self.note_timeout_at(t, self.config.si_eit_pf_interval);
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c — 25 ms minimum-gap check shared by
    /// 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8.
    ///
    /// Tracks last-seen time per **sub-table** — `(pid, table_id,
    /// table_id_extension)` — per ETSI TR 101 211 §4.4, the clause Table 5.0c
    /// cites for this dimension: the interval is measured between consecutive
    /// sections of one sub-table with the same `pid`, `table_id` and
    /// `table_id_extension`, regardless of whether their `section_number`s are
    /// the same or different (W-CONF-3, #1096). Keying on `section_number`
    /// instead both flagged legitimate back-to-back sections of a dense
    /// multi-section table and missed one sub-table's sections 0/1/2 sent 1 ms
    /// apart. `pid` is included so the same sub-table identity on different
    /// PIDs is not conflated.
    ///
    /// Called for every completed section on the well-known SI PIDs.
    fn check_si_min_gap(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        let table_id = section.table_id;

        // Only the tracked table_ids participate in the min-gap check.
        let min_gap_table_ids = [
            NIT_ACTUAL_TABLE_ID,
            SDT_ACTUAL_TABLE_ID,
            EIT_PF_ACTUAL_TABLE_ID,
            RST_TABLE_ID,
            TDT_TABLE_ID,
        ];
        if !min_gap_table_ids.contains(&table_id) {
            return;
        }

        let key = MinGapKey {
            pid,
            table_id,
            table_id_extension: section.extension_id,
        };

        if let Some(&last_time) = self.min_gap_timers.get(&key) {
            let gap = t.saturating_sub(last_time);
            if gap < self.config.si_min_gap {
                self.emit(
                    Indicator::SiMinGapError,
                    Some(pid),
                    t,
                    format!(
                        "table_id 0x{table_id:02X} table_id_extension 0x{extension:04X} on PID 0x{pid:04X}: gap {gap} µs < {limit} ms minimum",
                        extension = section.extension_id,
                        gap = gap.as_micros(),
                        limit = self.config.si_min_gap.as_millis(),
                    ),
                );
            }
        }

        if self.min_gap_timers.len() >= self.config.max_tracked_si_keys.get()
            && !self.min_gap_timers.contains_key(&key)
        {
            let oldest = self
                .min_gap_timers
                .iter()
                .min_by_key(|(_, seen)| **seen)
                .map(|(k, _)| *k);
            if let Some(oldest) = oldest {
                self.min_gap_timers.remove(&oldest);
            }
        }
        self.min_gap_timers.insert(key, t);
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicators 3.1.b / 3.5.b / 3.6.b —
    /// `_other` repetition interval check.
    ///
    /// Only checks once the sub-table's presence is **established** (observed
    /// at least twice). A stream that legitimately carries no `_other` table
    /// is never flagged.
    fn check_other_repetition(&mut self, table_id: u8, section_number: u8, pid: Pid, t: Duration) {
        // Only the three `_other` table_ids.
        if table_id != NIT_OTHER_TABLE_ID
            && table_id != SDT_OTHER_TABLE_ID
            && table_id != EIT_PF_OTHER_TABLE_ID
        {
            return;
        }

        let key = (table_id, section_number);
        let entry =
            self.other_repetition_timers
                .entry(key)
                .or_insert_with(|| OtherRepetitionState {
                    occurrences: 0,
                    last_seen: Duration::ZERO,
                });

        entry.occurrences += 1;

        // Snapshot what we need before any emit.
        let should_report = entry.occurrences >= SI_OTHER_MIN_OCCURRENCES
            && t.saturating_sub(entry.last_seen) > self.config.si_other_interval;
        let last_seen = entry.last_seen;

        entry.last_seen = t;

        if should_report {
            let indicator = match table_id {
                NIT_OTHER_TABLE_ID => Indicator::NitOtherError,
                SDT_OTHER_TABLE_ID => Indicator::SdtOtherError,
                _ => Indicator::EitOtherError,
            };
            let (table_name, clause) = match table_id {
                NIT_OTHER_TABLE_ID => ("NIT_other (0x41)", "3.1.b"),
                SDT_OTHER_TABLE_ID => ("SDT_other (0x46)", "3.5.b"),
                _ => ("EIT_other (0x4F)", "3.6.b"),
            };
            let interval = t.saturating_sub(last_seen);
            let interval_ms = interval.as_millis();
            let limit = self.config.si_other_interval.as_secs();
            self.emit(
                indicator,
                Some(pid),
                t,
                format!(
                    "{table_name} section_number {section_number}: interval {interval_ms} ms exceeds {limit} s ({clause})",
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.6.c — EIT_PF_error: track
    /// section-0/section-1 presence per sub-table.
    ///
    /// A sub-table is keyed by `(service_id, transport_stream_id,
    /// original_network_id)`. If either section exists, both should.
    fn track_eit_pf_pair(&mut self, section_bytes: &[u8], t: Duration) {
        let table_id = match Section::parse(section_bytes) {
            Ok(s) => s.table_id,
            Err(_) => return,
        };

        // Only EIT P/F actual
        if table_id != EIT_PF_ACTUAL_TABLE_ID {
            return;
        }

        let eit = match EitSection::parse(section_bytes) {
            Ok(e) => e,
            Err(_) => return,
        };

        if eit.section_number > 1 {
            // Only sections '0' (present) and '1' (following) participate.
            return;
        }

        let key = EitSubTableKey {
            service_id: eit.service_id,
            transport_stream_id: eit.transport_stream_id,
            original_network_id: eit.original_network_id,
        };

        if self.eit_pf_pairs.len() >= self.config.max_tracked_si_keys.get()
            && !self.eit_pf_pairs.contains_key(&key)
        {
            return;
        }

        let entry = self
            .eit_pf_pairs
            .entry(key)
            .or_insert_with(|| EitPfPairState {
                has_section_0: false,
                has_section_1: false,
                reported: false,
                first_incomplete_at: None,
            });

        if eit.section_number == 0 {
            entry.has_section_0 = true;
        } else {
            entry.has_section_1 = true;
        }

        let mut new_incomplete = false;
        if entry.first_incomplete_at.is_none() && (entry.has_section_0 != entry.has_section_1) {
            entry.first_incomplete_at = Some(t);
            new_incomplete = true;
        }

        if entry.has_section_0 && entry.has_section_1 {
            entry.first_incomplete_at = None;
        }
        if new_incomplete {
            self.note_timeout_at(t, self.config.si_eit_pf_interval);
        }
    }

    /// Evaluate EIT P/F pairing and emit EIT_PF_error for any sub-table where
    /// one section exists without the other for longer than the EIT P/F
    /// repetition interval (2 s per EN 300 468 §5.2.4).
    fn check_eit_pf_pairs(&mut self, t: Duration) {
        let limit = self.config.si_eit_pf_interval;

        let to_report: Vec<EitSubTableKey> = self
            .eit_pf_pairs
            .iter()
            .filter_map(|(&key, state)| {
                if state.reported {
                    return None;
                }
                match (state.has_section_0, state.has_section_1) {
                    (true, false) | (false, true) => {
                        if let Some(first_at) = state.first_incomplete_at {
                            if t.saturating_sub(first_at) > limit {
                                Some(key)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            })
            .collect();

        for key in to_report {
            if let Some(state) = self.eit_pf_pairs.get_mut(&key) {
                state.reported = true;
            }
            self.emit(
                Indicator::EitPfError,
                Some(PID_EIT),
                t,
                format!(
                    "EIT P/F sub-table (service_id=0x{:04X} ts_id=0x{:04X} onw_id=0x{:04X}): one section present without the other",
                    key.service_id, key.transport_stream_id, key.original_network_id,
                ),
            );
        }
    }

    /// Dispatch `_other` repetition tracking for completed SI sections on
    /// the well-known PIDs. Only sections with `table_id` NIT_other (0x41),
    /// SDT_other (0x46), or EIT P/F other (0x4F) are tracked.
    fn check_si_other_section(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        let table_id = section.table_id;
        if table_id != NIT_OTHER_TABLE_ID
            && table_id != SDT_OTHER_TABLE_ID
            && table_id != EIT_PF_OTHER_TABLE_ID
        {
            return;
        }

        self.check_other_repetition(table_id, section.section_number, pid, t);
    }

    /// T-STD buffer model processing: run the buffer simulation for one TS
    /// packet and evaluate indicators 3.3 (Buffer_error), 3.9
    /// (Empty_buffer_error), and 3.10 (Data_delay_error).
    ///
    /// # Buffer model
    ///
    /// - **TBn** (per-PID, 512 bytes): each payload PID gets a transport
    ///   buffer. The full 188-byte packet (minus sync) enters the buffer
    ///   instantaneously at the caller's timestamp `t`. The buffer drains at
    ///   the stream's effective bitrate (estimated from accumulated bytes
    ///   divided by elapsed wall-clock time, clamped to a floor of
    ///   125 kbit/s).
    /// - **TBsys** (global, 512 bytes, 1 Mbit/s leak): the PSI/SI PIDs (PAT,
    ///   CAT, NIT, SDT/BAT, EIT, RST, TDT/TOT) feed into TBsys. When a
    ///   completed section is assembled and passed to the SI/PSI decoder, the
    ///   section bytes are removed from TBsys.
    ///
    /// # Known limitation
    ///
    /// The effective bitrate estimate from accumulated bytes / wall-clock time
    /// is inherently approximate when the caller's timestamps do not match the
    /// actual transport rate. The monitor documents this: the caller is
    /// responsible for supplying realistic timestamps.
    fn process_tstd(&mut self, header: &mpeg_ts::ts::TsHeader, ts_packet: &[u8], t: Duration) {
        let pid = header.pid;

        // Periodic TBsys drain and empty-interval check. TBsys feeds at
        // section-completion, but we must drain it on every packet to
        // accurately model the 1 Mbit/s continuous drain rate.
        self.tstd.drain_tb_sys(t);

        // ── TBsys: PSI/SI PIDs ──────────────────────────────────────────
        let is_si_pid = pid == PID_PAT
            || pid == PID_CAT
            || pid == PID_NIT
            || pid == PID_SDT_BAT
            || pid == PID_EIT
            || pid == PID_RST
            || pid == PID_TDT_TOT;

        // Count the packet bytes for T-STD accounting.
        // The T-STD model uses the full 188-byte TS packet as the arrival
        // unit (ISO/IEC 13818-1 §2.4.2.3: the transport buffer receives TS
        // packets and strips the TS header + adaptation field before passing
        // bytes downstream; but for TBn overflow, the relevant input unit
        // is the packet's contribution to buffer occupancy).
        let packet_bytes = ts_packet.len() as u64;

        if is_si_pid && header.has_payload() {
            // TBsys is fed per TS packet, at reassembly time in `feed`'s
            // sections 6/6b/6c (see `feed_tbsys_bytes`, issue #1035) — as
            // each packet's payload physically arrives, not once with a
            // whole section's length when it finishes reassembling. This
            // branch is a no-op: the drain above already keeps TBsys current
            // for the empty/delay checks performed inside `feed_tbsys_bytes`.
        }

        // ── TBn: per-PID buffers for all non-SI, non-null PIDs ──────────
        if pid == PID_NULL || is_si_pid {
            return;
        }

        // Compute T-STD checks without holding a mutable borrow on self.tstd
        // across any self.emit() calls. We collect the events to emit, then
        // emit them after releasing the borrow.
        struct TstdCheck {
            buffer_overflow: bool,
            empty_interval: bool,
            delay_exceeded: bool,
        }

        let check = {
            let entry = self.tstd.pid_buffers.entry(pid).or_insert_with(|| {
                // Initial leak rate conservatively high: the effective
                // bitrate will be estimated once we have timing data.
                tstd::PidStdState::new(INITIAL_TB_LEAK_RATE_BYTES_PER_SEC, t)
            });

            // Accumulate bytes for effective bitrate estimation.
            entry.total_bytes += packet_bytes;

            // Estimate the effective transport rate from accumulated bytes
            // and elapsed wall-clock time. Wait until we have at least
            // 1 ms of history before estimating; use a default of
            // ~6 Mbit/s (750 KB/s) until then.
            let leak = {
                let elapsed_us = t.saturating_sub(entry.first_seen).as_micros() as u64;
                if elapsed_us >= MICROS_PER_MILLI {
                    // bytes per second = total_bytes * MICROS_PER_SEC / elapsed_us
                    (entry.total_bytes * MICROS_PER_SEC / elapsed_us).max(tstd::TB_LEAK_RATE_FLOOR)
                } else {
                    // Default: generous initial rate (~40 Mbit/s).
                    // This prevents false overflows during the first
                    // millisecond before we have enough data to estimate
                    // the effective bitrate. For a real ~38 Mbit/s stream
                    // with 40 µs inter-packet, this is close enough to
                    // prevent overflow during the convergence period.
                    BOOTSTRAP_TB_LEAK_RATE_BYTES_PER_SEC
                }
            };
            entry.tb.set_leak_rate(leak);

            // Drain the buffer TO the current time (i.e. drain up to the
            // arrival instant of this packet, before the packet data enters).
            entry.tb.drain_to(t);

            let buffer_overflow = {
                // Drain, then feed (for occupancy tracking). We do NOT flag
                // TBn overflow as BufferError — accurate overflow detection
                // requires the coded bitrate Rxn from descriptors
                // (multiplex_buffer_descriptor). Without that, the
                // estimated leak rate is approximate and produces false
                // positives on clean streams. TBn occupancy is still
                // tracked for empty-interval and data-delay checks.
                entry.tb.drain_to(t);
                let _overflow = entry.tb.feed(packet_bytes, t);
                false
            };
            let empty_interval = entry.tb.check_empty_interval(t) && !entry.empty_reported;
            let delay_exceeded = if let Some(delay) = entry.tb.delay_secs(t) {
                delay > tstd::DATA_DELAY_LIMIT_SECS as f64 && !entry.delay_reported
            } else {
                false
            };

            if empty_interval {
                entry.empty_reported = true;
            }
            if delay_exceeded {
                entry.delay_reported = true;
            }
            entry.last_packet_time = t;

            TstdCheck {
                buffer_overflow,
                empty_interval,
                delay_exceeded,
            }
        };

        if check.buffer_overflow {
            self.emit(
                Indicator::BufferError,
                Some(pid),
                t,
                format!(
                    "TBn overflow on PID 0x{pid:04X}: {} byte capacity exceeded",
                    tstd::TB_SIZE,
                ),
            );
        }

        if check.empty_interval {
            self.emit(
                Indicator::EmptyBufferError,
                Some(pid),
                t,
                format!(
                    "TBn not empty in the last {} s on PID 0x{pid:04X}",
                    tstd::TB_EMPTY_INTERVAL_SECS,
                ),
            );
        }

        if check.delay_exceeded {
            self.emit(
                Indicator::DataDelayError,
                Some(pid),
                t,
                format!(
                    "TBn data delay exceeds {} s on PID 0x{pid:04X}",
                    tstd::DATA_DELAY_LIMIT_SECS,
                ),
            );
        }
    }

    /// Run the presence and pairing sweeps only when a timer can have expired.
    fn check_timeouts(&mut self, t: Duration) {
        if !self.timeout_sweep_due && t < self.next_timeout_check {
            return;
        }
        self.timeout_sweep_due = false;
        self.check_presence_timeouts(t);
        self.check_eit_pf_pairs(t);
        self.recompute_next_timeout();
    }

    /// Earliest instant at which a current timer's `>` comparison can first
    /// become true, or `Duration::MAX` when nothing is armed to report.
    fn recompute_next_timeout(&mut self) {
        let mut next = Duration::MAX;
        let mut consider = |base: Duration, limit: Duration| {
            let deadline = base
                .saturating_add(limit)
                .saturating_add(Duration::from_nanos(1));
            if deadline < next {
                next = deadline;
            }
        };
        if self.pat_timer.armed && !self.pat_timer.reported {
            consider(self.pat_timer.last_seen, self.config.pat_max_interval);
        }
        for tracking in self.pmt_trackings.values() {
            if tracking.timer.armed && !tracking.timer.reported {
                consider(tracking.timer.last_seen, self.config.pmt_max_interval);
            }
        }
        for tracking in self.es_trackings.values() {
            if tracking.timer.armed && !tracking.timer.reported {
                consider(tracking.timer.last_seen, self.config.pid_error_period);
            }
        }
        for (&table_id, timer) in &self.si_timers {
            if !timer.armed || timer.reported {
                continue;
            }
            let limit = match table_id {
                NIT_ACTUAL_TABLE_ID => self.config.si_nit_interval,
                SDT_ACTUAL_TABLE_ID => self.config.si_sdt_interval,
                EIT_PF_ACTUAL_TABLE_ID => self.config.si_eit_pf_interval,
                TDT_TABLE_ID => self.config.si_tdt_interval,
                _ => continue,
            };
            consider(timer.last_seen, limit);
        }
        for timer in &self.eit_pf_section_timers {
            if timer.armed && !timer.reported {
                consider(timer.last_seen, self.config.si_eit_pf_interval);
            }
        }
        for state in self.eit_pf_pairs.values() {
            if !state.reported
                && let Some(first_at) = state.first_incomplete_at
            {
                consider(first_at, self.config.si_eit_pf_interval);
            }
        }
        for timer in self.unreferenced_pid_timers.values() {
            if !timer.reported {
                consider(timer.first_seen, self.config.unreferenced_pid_period);
            }
        }
        self.next_timeout_check = next;
    }

    /// Pull a newly armed or refreshed deadline into the next-sweep gate.
    fn note_timeout_at(&mut self, base: Duration, limit: Duration) {
        let deadline = base
            .saturating_add(limit)
            .saturating_add(Duration::from_nanos(1));
        if deadline < self.next_timeout_check {
            self.next_timeout_check = deadline;
        }
    }

    /// Evaluate all presence/absence timeouts against the current time `t`.
    fn check_presence_timeouts(&mut self, t: Duration) {
        // 1.3.a: PAT presence timeout.
        //
        // W-CONF-4 (#1096): the timer is armed from the first in-sync packet,
        // not from `Duration::ZERO`, because the caller clock may start at the
        // UNIX epoch or at a PCR-derived value — a zero baseline against an
        // epoch clock makes the first packet look like an unbounded absence.
        //
        // W-CONF-1 (#1096): the *refresh* still happens only for a completed,
        // CRC-valid table_id 0x00 section, so a stream whose sections all fail
        // CRC or carry a different table_id does time out.
        if !self.pat_timer.armed {
            self.pat_timer.anchor(t);
        }
        if t.saturating_sub(self.pat_timer.last_seen) > self.config.pat_max_interval
            && !self.pat_timer.reported
        {
            self.pat_timer.reported = true;
            self.emit(
                Indicator::PatError2,
                Some(PID_PAT),
                t,
                format!(
                    "no PAT section within {} ms",
                    self.config.pat_max_interval.as_millis()
                ),
            );
        }

        // 1.5.a: PMT presence timeout per program_map_PID
        // Collect PIDs that need events, then emit outside the iteration.
        // A program_map_PID discovered in process_pat_section is armed from
        // that discovery (W-CONF-4); anything else is armed here so the
        // absence window never runs back to `Duration::ZERO` on an
        // epoch-based caller clock.
        let mut to_anchor: Vec<Pid> = Vec::new();
        for (&pid, tracking) in self.pmt_trackings.iter_mut() {
            if !tracking.timer.armed {
                tracking.timer.anchor(t);
            }
            if tracking.timer.armed && !tracking.timer.reported {
                let absence = t.saturating_sub(tracking.timer.last_seen);
                if absence > self.config.pmt_max_interval {
                    to_anchor.push(pid);
                }
            }
        }
        let pmt_timeouts: Vec<(Pid, u64)> = to_anchor
            .iter()
            .map(|&pid| (pid, self.config.pmt_max_interval.as_millis() as u64))
            .collect();
        for (pid, interval_ms) in pmt_timeouts {
            if let Some(tracking) = self.pmt_trackings.get_mut(&pid) {
                tracking.timer.reported = true;
            }
            self.emit(
                Indicator::PmtError2,
                Some(pid),
                t,
                format!("no PMT section on program_map_PID 0x{pid:04X} within {interval_ms} ms"),
            );
        }

        // 1.6: PID_error — referenced PID absence
        let pid_timeouts: Vec<(Pid, u64)> = self
            .es_trackings
            .iter()
            .filter_map(|(&pid, tracking)| {
                if !tracking.timer.armed || tracking.timer.reported {
                    return None;
                }
                // 1.6 measures absence from when the PID was last seen; a PID
                // a PAT/PMT version has only just started to reference is
                // anchored at that discovery (see process_pmt_section), so the
                // window never runs back to `Duration::ZERO` on an epoch-based
                // caller clock (W-CONF-4, #1096).
                if t.saturating_sub(tracking.timer.last_seen) > self.config.pid_error_period {
                    Some((pid, self.config.pid_error_period.as_secs()))
                } else {
                    None
                }
            })
            .collect();
        for (pid, period_secs) in pid_timeouts {
            if let Some(tracking) = self.es_trackings.get_mut(&pid) {
                tracking.timer.reported = true;
            }
            self.emit(
                Indicator::PidError,
                Some(pid),
                t,
                format!("referenced PID 0x{pid:04X} absent for > {period_secs} s"),
            );
        }

        // 3.2: SI_repetition_error — maximum interval for tracked SI tables.
        // Collect table_ids that need events, then emit outside the iteration.
        let si_timeouts: Vec<(u8, u64, Pid, u64)> = self
            .si_timers
            .iter()
            .filter_map(|(&table_id, timer)| {
                if !timer.armed || timer.reported {
                    return None;
                }
                let (limit, pid) = match table_id {
                    NIT_ACTUAL_TABLE_ID => (self.config.si_nit_interval, PID_NIT),
                    SDT_ACTUAL_TABLE_ID => (self.config.si_sdt_interval, PID_SDT_BAT),
                    EIT_PF_ACTUAL_TABLE_ID => (self.config.si_eit_pf_interval, PID_EIT),
                    TDT_TABLE_ID => (self.config.si_tdt_interval, PID_TDT_TOT),
                    _ => return None,
                };
                let interval = t.saturating_sub(timer.last_seen);
                if interval > limit {
                    Some((
                        table_id,
                        interval.as_millis() as u64,
                        pid,
                        limit.as_millis() as u64,
                    ))
                } else {
                    None
                }
            })
            .collect();
        for (table_id, interval_ms, pid, limit_ms) in si_timeouts {
            if let Some(timer) = self.si_timers.get_mut(&table_id) {
                timer.reported = true;
            }
            // The four `_actual` table_ids share this ONE lazily-armed
            // timer: an absence past the interval is simultaneously
            // SI_repetition_error (3.2, the general repetition-rate
            // indicator, emitted unconditionally below) AND the presence
            // dimension of the corresponding table-specific indicator
            // (NIT_error 3.1 / SDT_error 3.5 / EIT_error 3.6 / TDT_error 3.8)
            // — the same underlying absence, per the spec's historical
            // combined indicator vs. the split `_actual` variants (see
            // private/specs-verified/dvb/dvb-conformance/tr_101_290.md notes 2-4).
            let (table_name, group_indicator) = match table_id {
                NIT_ACTUAL_TABLE_ID => ("NIT_actual", Some(Indicator::NitError)),
                SDT_ACTUAL_TABLE_ID => ("SDT_actual", Some(Indicator::SdtError)),
                EIT_PF_ACTUAL_TABLE_ID => ("EIT_P/F_actual", Some(Indicator::EitError)),
                TDT_TABLE_ID => ("TDT", Some(Indicator::TdtError)),
                _ => ("unknown", None),
            };
            self.emit(
                Indicator::SiRepetitionError,
                Some(pid),
                t,
                format!("{table_name} repetition interval {interval_ms} ms exceeds {limit_ms} ms"),
            );
            if let Some(indicator) = group_indicator {
                self.emit(
                    indicator,
                    Some(pid),
                    t,
                    format!("no {table_name} section on PID 0x{pid:04X} within {limit_ms} ms"),
                );
            }
        }

        // 3.6.a: one EIT_PF_actual section ('0' or '1') absent while its
        // partner keeps arriving. Both absent is the table-level 3.2 timer's.
        let eit_limit = self.config.si_eit_pf_interval;
        for section in 0..EIT_PF_SECTIONS {
            let own = &self.eit_pf_section_timers[section];
            let partner = &self.eit_pf_section_timers[EIT_PF_SECTIONS - 1 - section];
            let gap = t.saturating_sub(own.last_seen);
            if own.armed
                && !own.reported
                && gap > eit_limit
                && partner.armed
                && t.saturating_sub(partner.last_seen) <= eit_limit
            {
                self.eit_pf_section_timers[section].reported = true;
                self.emit(
                    Indicator::EitError,
                    Some(PID_EIT),
                    t,
                    format!(
                        "EIT_P/F_actual section '{section}' absent for {} ms (limit {} ms) while the other section keeps arriving",
                        gap.as_millis(),
                        eit_limit.as_millis(),
                    ),
                );
            }
        }

        // 3.4: Unreferenced_PID — a PID persisting beyond the presence
        // threshold without being referenced by the PAT/CAT/a PMT or one of
        // the well-known SI PIDs.
        let unref_timeouts: Vec<(Pid, u64)> = self
            .unreferenced_pid_timers
            .iter()
            .filter_map(|(&pid, timer)| {
                if timer.reported {
                    return None;
                }
                let elapsed = t.saturating_sub(timer.first_seen);
                if elapsed > self.config.unreferenced_pid_period {
                    Some((pid, self.config.unreferenced_pid_period.as_millis() as u64))
                } else {
                    None
                }
            })
            .collect();
        for (pid, period_ms) in unref_timeouts {
            if let Some(timer) = self.unreferenced_pid_timers.get_mut(&pid) {
                timer.reported = true;
            }
            self.emit(
                Indicator::UnreferencedPid,
                Some(pid),
                t,
                format!(
                    "PID 0x{pid:04X} present for > {period_ms} ms without being referenced by PAT/CAT/a PMT or a well-known SI PID"
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod timeout_oracle;
