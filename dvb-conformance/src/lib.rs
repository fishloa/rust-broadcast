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
//! Indicators 3.3, 3.9 and 3.10 come from the transport buffers TBn/TBsys
//! and, with [`Config::with_tstd_reporting`], from [`tstd_model`], the
//! H.222.0 §2.4.2 main buffers (Bsys, Bn, MBn, EBn) of one program timed by
//! its PCR. The crate is `no_std` + `alloc` without the `std` feature.
//!
//! # Quickstart
//!
//! ```rust
//! # #[cfg(feature = "std")]
//! # fn main() {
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
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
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

mod config;
mod indicator;
mod monitor;
mod preset_units;
mod tstd;
mod tstd_drive;
pub mod tstd_model;

pub use config::Config;
pub use indicator::*;
pub use monitor::*;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroUsize;
use core::time::Duration;

use tstd::TstdModel;
use tstd_drive::MainTstdDriver;
use tstd_model::LevelValues;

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
/// Timer state for a presence/absence check (shared by 1.3.a, 1.5.a, 1.6).
///
/// W-CONF-1 (#1096): a *presence* timer (1.3.a PAT, 1.5.a PMT) is refreshed
/// only by a **completed section** of the monitored table — TR 101 290
/// Table 5.0a 1.3.a's error condition is sections with table_id 0x00 not
/// occurring on PID 0x0000 at least every 0,5 s, so payload bytes that never assemble
/// into a section, or that assemble into a CRC-failing or wrong-table_id
/// section, must not keep the timer fresh.
///
/// W-CONF-4 (#1096): a timer built with [`unarmed`](Self::unarmed) has no
/// meaningful `last_seen` yet, and the timeout check skips it until
/// something arms it. The caller clock may start anywhere (zero, a
/// UNIX-epoch or a PCR-derived time), so a zero-initialised `last_seen`
/// compared against an epoch-based clock would fire 1.3.a/1.5.a/1.6 on the
/// first packet.
#[cfg(test)]
mod tests;
#[cfg(test)]
mod timeout_oracle;
