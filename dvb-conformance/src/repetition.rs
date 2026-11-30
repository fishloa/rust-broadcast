//! The section-repetition intervals ETSI TR 101 211 sets for a DVB transport
//! stream, and ETSI TR 101 290 v1.4.1 Table 5.0c turns into repetition
//! indicators.
//!
//! One table serves both sides of the measure: a monitor comparing an
//! observed interval against the maximum, and a multiplexer scheduling a
//! table at the interval the spec asks for. A value lives here once, so the
//! two cannot drift apart.
//!
//! The table models the intervals only. A scheduler that needs the floor as a
//! *validated* value of its own supplies it, since this crate's job is to
//! measure a stream, not to build one.

use core::time::Duration;

/// The repetition intervals of ETSI TR 101 211 §4.4 and ETSI TR 101 290
/// v1.4.1 Table 5.0c.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RepetitionTable {
    /// Minimum interval between two sections of the same
    /// `(table_id, section_number)` on the same PID (Table 5.0c rows 3.1.a,
    /// 3.2, 3.5.a, 3.6.a, 3.7, 3.8).
    pub minimum: Duration,
    /// Maximum interval between NIT_actual sections (Table 5.0c 3.2).
    pub nit_actual_max: Duration,
    /// Maximum interval between SDT_actual sections (Table 5.0c 3.2).
    pub sdt_actual_max: Duration,
    /// Maximum interval between EIT present/following actual sections
    /// (Table 5.0c 3.2).
    pub eit_pf_actual_max: Duration,
    /// Maximum interval between TDT sections (Table 5.0c 3.2).
    pub tdt_max: Duration,
    /// Maximum interval between TOT sections (TR 101 211 §4.4).
    pub tot_max: Duration,
    /// Maximum interval between `_other` sections with one
    /// `section_number` (Table 5.0c 3.1.b, 3.5.b, 3.6.b; TR 101 211 §4.4).
    pub other_tables_max: Duration,
}

impl RepetitionTable {
    /// The intervals an ETSI TR 101 211 stream is required to keep.
    pub const STANDARD: Self = Self {
        minimum: Duration::from_millis(25),
        nit_actual_max: Duration::from_secs(10),
        sdt_actual_max: Duration::from_secs(2),
        eit_pf_actual_max: Duration::from_secs(2),
        tdt_max: Duration::from_secs(30),
        tot_max: Duration::from_secs(30),
        other_tables_max: Duration::from_secs(10),
    };
}

/// The minimum interval between sections of one `(table_id, section_number)`
/// on one PID.
pub const MINIMUM: Duration = RepetitionTable::STANDARD.minimum;

/// Maximum NIT_actual repetition interval.
pub const NIT_ACTUAL: Duration = RepetitionTable::STANDARD.nit_actual_max;

/// Maximum SDT_actual repetition interval.
pub const SDT_ACTUAL: Duration = RepetitionTable::STANDARD.sdt_actual_max;

/// Maximum EIT present/following actual repetition interval.
pub const EIT_PF_ACTUAL: Duration = RepetitionTable::STANDARD.eit_pf_actual_max;

/// Maximum TDT repetition interval.
pub const TDT: Duration = RepetitionTable::STANDARD.tdt_max;

/// Maximum TOT repetition interval.
pub const TOT: Duration = RepetitionTable::STANDARD.tot_max;

/// Maximum interval between `_other` sections with one `section_number`.
pub const OTHER_TABLES: Duration = RepetitionTable::STANDARD.other_tables_max;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    #[test]
    fn the_standard_table_matches_the_indicator_constants() {
        assert_eq!(MINIMUM, Duration::from_millis(25));
        assert_eq!(NIT_ACTUAL, Duration::from_secs(10));
        assert_eq!(SDT_ACTUAL, Duration::from_secs(2));
        assert_eq!(EIT_PF_ACTUAL, Duration::from_secs(2));
        assert_eq!(TDT, Duration::from_secs(30));
        assert_eq!(TOT, Duration::from_secs(30));
        assert_eq!(OTHER_TABLES, Duration::from_secs(10));
    }

    #[test]
    fn the_config_defaults_are_the_table() {
        let config = Config::new(core::num::NonZeroUsize::MAX);
        assert_eq!(config.si_nit_interval, NIT_ACTUAL);
        assert_eq!(config.si_sdt_interval, SDT_ACTUAL);
        assert_eq!(config.si_eit_pf_interval, EIT_PF_ACTUAL);
        assert_eq!(config.si_tdt_interval, TDT);
        assert_eq!(config.si_min_gap, MINIMUM);
        assert_eq!(config.si_other_interval, OTHER_TABLES);
    }
}
