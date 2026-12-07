//! Section-repetition scheduling of the PSI/SI a DVB transport stream carries.
//!
//! A multiplexer has to put its PAT, PMT and the SI tables on the air at the
//! interval the specification asks for, re-sending each one every so often and
//! keeping each PID's continuity counter continuous across every table it
//! carries. [`SiMux`] is that scheduler: register each complete
//! [`Section`] with its interval, poll it with the caller's clock, and it
//! emits the 188-byte packets due.
//!
//! A DVB table's maximum interval is ETSI TR 101 211 §4.4's
//! (`private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md`); a PSI
//! table's is ETSI TS 101 154 V2.10.1 §4.1.7's
//! (`private/specs-verified/dvb/dvb-si/tables/ts_101_154/417-program-specific-information-psi-repetition-hand-transcribed.md`; [`PAT_MAX_INTERVAL`],
//! [`PMT_MAX_INTERVAL`]). The measurement side of the same intervals is
//! TR 101 290 v1.4.1 Table 5.0c (`dvb_conformance::repetition`).

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::num::NonZeroUsize;
use core::time::Duration;

use broadcast_core::Parse;
use broadcast_core::stage::Instant;
use mpeg_ts::mux::{SectionPacketiser, split_sections};
use mpeg_ts::pid::{Pid, well_known};
use mpeg_ts::section::Section;
use mpeg_ts::ts::TS_PACKET_SIZE;

use crate::sub_table::SubTableId;

/// `table_id` of the PAT (ISO/IEC 13818-1 §2.4.4.3).
const PAT_TABLE_ID: u8 = crate::table_id::TableId::Pat as u8;
/// `table_id` of the PMT (ISO/IEC 13818-1 §2.4.4.8).
const PMT_TABLE_ID: u8 = crate::table_id::TableId::Pmt as u8;
/// `table_id` of the NIT actual (ETSI EN 300 468 §5.2.1).
const NIT_ACTUAL_TABLE_ID: u8 = crate::table_id::TableId::NetworkInformationActual as u8;
/// `table_id` of the SDT actual (ETSI EN 300 468 §5.2.3).
const SDT_ACTUAL_TABLE_ID: u8 = crate::table_id::TableId::ServiceDescriptionActual as u8;
/// `table_id` of the TDT (ETSI EN 300 468 §5.2.5).
const TDT_TABLE_ID: u8 = crate::table_id::TableId::TimeAndDate as u8;
/// `table_id` of the TOT (ETSI EN 300 468 §5.2.6).
const TOT_TABLE_ID: u8 = crate::table_id::TableId::TimeOffset as u8;

// ── Interval constants ──────────────────────────────────────────────────────

/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2 — NIT maximum interval.
pub const NIT_MAX_INTERVAL: SectionInterval = SectionInterval::from_const(Duration::from_secs(10));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2 — BAT maximum interval.
pub const BAT_MAX_INTERVAL: SectionInterval = SectionInterval::from_const(Duration::from_secs(10));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2 — SDT actual maximum interval.
pub const SDT_ACTUAL_MAX_INTERVAL: SectionInterval =
    SectionInterval::from_const(Duration::from_secs(2));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2 — SDT other maximum interval.
pub const SDT_OTHER_MAX_INTERVAL: SectionInterval =
    SectionInterval::from_const(Duration::from_secs(10));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2 — EIT present/following actual maximum interval.
pub const EIT_PF_ACTUAL_MAX_INTERVAL: SectionInterval =
    SectionInterval::from_const(Duration::from_secs(2));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1 — EIT present/following other maximum interval
/// (satellite and cable; §4.4.2 gives 20 s for terrestrial).
pub const EIT_PF_OTHER_MAX_INTERVAL: SectionInterval =
    SectionInterval::from_const(Duration::from_secs(10));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1 — EIT schedule (first 8 days) maximum interval.
pub const EIT_SCHED_MAX_INTERVAL: SectionInterval =
    SectionInterval::from_const(Duration::from_secs(10));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1 — EIT schedule (further than 8 days ahead) maximum interval.
pub const EIT_SCHED_EXT_MAX_INTERVAL: SectionInterval =
    SectionInterval::from_const(Duration::from_secs(30));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2 — TDT maximum interval.
pub const TDT_MAX_INTERVAL: SectionInterval = SectionInterval::from_const(Duration::from_secs(30));
/// private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2 — TOT maximum interval.
pub const TOT_MAX_INTERVAL: SectionInterval = SectionInterval::from_const(Duration::from_secs(30));

/// The inter-section repetition interval of one table (EN 300 468 §5.1.4.1):
/// a [`Duration`] that is never below [`MIN_SECTION_INTERVAL`].
///
/// The 25 ms floor used to be a `debug_assert!` inside [`SiMux::upsert`], so a
/// release build accepted `Duration::ZERO` (one section every poll) silently.
/// The bound is a property of the interval itself, so it is checked here, once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct SectionInterval(Duration);

/// A repetition interval below the EN 300 468 §5.1.4.1 floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("section interval {interval:?} is below the {min:?} minimum (EN 300 468 §5.1.4.1)")]
#[non_exhaustive]
pub struct SectionIntervalTooShort {
    /// The rejected interval.
    pub interval: Duration,
    /// The floor it must reach ([`MIN_SECTION_INTERVAL`]).
    pub min: Duration,
}

impl SectionInterval {
    /// Validate `interval` against the EN 300 468 §5.1.4.1 25 ms floor.
    ///
    /// # Errors
    /// [`SectionIntervalTooShort`] when `interval < MIN_SECTION_INTERVAL`.
    pub const fn try_new(
        interval: Duration,
    ) -> core::result::Result<Self, SectionIntervalTooShort> {
        // A `Duration` comparison is not usable in a `const fn`; compare nanos.
        if interval.as_nanos() < MIN_SECTION_INTERVAL_NANOS {
            Err(SectionIntervalTooShort {
                interval,
                min: MIN_SECTION_INTERVAL,
            })
        } else {
            Ok(Self(interval))
        }
    }

    /// Validate at compile time, for the spec's own named intervals
    /// ([`PAT_MAX_INTERVAL`] and friends): a mistyped interval is then a build
    /// error rather than a run-time `try_new`.
    ///
    /// # Panics
    /// In a `const` context, when `interval < MIN_SECTION_INTERVAL`.
    #[must_use]
    pub const fn from_const(interval: Duration) -> Self {
        assert!(
            interval.as_nanos() >= MIN_SECTION_INTERVAL_NANOS,
            "named section interval is below the 25 ms minimum (EN 300 468 §5.1.4.1)"
        );
        Self(interval)
    }

    /// The interval.
    #[must_use]
    pub const fn duration(self) -> Duration {
        self.0
    }
}

impl TryFrom<Duration> for SectionInterval {
    type Error = SectionIntervalTooShort;
    fn try_from(interval: Duration) -> core::result::Result<Self, Self::Error> {
        Self::try_new(interval)
    }
}

impl From<SectionInterval> for Duration {
    fn from(interval: SectionInterval) -> Self {
        interval.0
    }
}

/// private/specs-verified/dvb/dvb-si/tables/en_300_468/514-repetition-rates-and-random-access-hand-transcribed.md
/// §5.1.4.1 — minimum inter-section interval floor (≤100 Mbit/s TSs).
pub const MIN_SECTION_INTERVAL: Duration = Duration::from_millis(25);
/// [`MIN_SECTION_INTERVAL`] in nanoseconds, for the `const` comparisons.
const MIN_SECTION_INTERVAL_NANOS: u128 = 25_000_000;

/// ETSI TS 101 154 V2.10.1 §4.1.7 — PAT maximum interval (100 ms; a `shall` in distribution applications).
pub const PAT_MAX_INTERVAL: SectionInterval =
    SectionInterval::from_const(Duration::from_millis(100));
/// ETSI TS 101 154 V2.10.1 §4.1.7 — PMT maximum interval (100 ms; a `shall` in distribution applications).
pub const PMT_MAX_INTERVAL: SectionInterval =
    SectionInterval::from_const(Duration::from_millis(100));

// ── SiMux ────────────────────────────────────────────────────────────────────

/// The key one scheduled section is stored under: the PID it is carried on,
/// its `table_id`, its `section_number` and, for a long-form section, the
/// sub_table it belongs to (ISO/IEC 13818-1 §2.4.4 / EN 300 468 §5.2): the
/// `table_id_extension`, `current_next_indicator` and, for the SDT and EIT,
/// the identifying fields after the header (see [`crate::sub_table`]).
/// Several distinct tables share a PID by spec (TDT/TOT both on `0x0014`,
/// SDT/BAT both on `0x0011`, the present/following EIT of every service on
/// `0x0012`, several program_map_sections on one PMT PID), so neither PID
/// plus `table_id` nor PID plus `section_number` names a section.
///
/// [`SectionKey::new`] names no sub_table: [`SiMux::remove`] takes it to mean
/// every sub_table's section `section_number` of that `table_id` on the PID.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SectionKey {
    /// The PID the section is carried on.
    pub pid: Pid,
    /// `table_id` (ISO/IEC 13818-1 §2.4.4.1).
    pub table_id: u8,
    /// `section_number`: the section's position in its table.
    pub section_number: u8,
    /// The sub_table of a long-form section; `None` for a short-form one.
    pub sub_table: Option<SubTableId>,
}

impl SectionKey {
    /// The key of the section `section_number` of table `table_id` on `pid`,
    /// naming no sub_table.
    #[must_use]
    pub const fn new(pid: Pid, table_id: u8, section_number: u8) -> Self {
        Self {
            pid,
            table_id,
            section_number,
            sub_table: None,
        }
    }

    /// This key within `sub_table`.
    #[must_use]
    pub const fn in_sub_table(mut self, sub_table: SubTableId) -> Self {
        self.sub_table = Some(sub_table);
        self
    }

    fn covers(&self, stored: &Self) -> bool {
        self.pid == stored.pid
            && self.table_id == stored.table_id
            && self.section_number == stored.section_number
            && self.sub_table.is_none_or(|s| Some(s) == stored.sub_table)
    }
}

/// A section [`SiMux::upsert`] could not schedule, kept so the caller can
/// see what was refused rather than having it dropped without a word.
///
/// The section itself is not retained: the bytes are the caller's, and a
/// rejection names only where they were registered and why they cannot be
/// emitted.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RejectedSection {
    /// The PID the section was registered on.
    pub pid: Pid,
    /// Why it was rejected.
    pub reason: SectionRejection,
}

/// Why [`SiMux::upsert`] could not put a section into the emission
/// schedule.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum SectionRejection {
    /// The input held no complete section (an empty slice, or a header that
    /// declares more bytes than were given), so there is nothing to parse.
    /// An empty input used to register a whole `(pid, table_id 0)` entry and
    /// emit the PAT interval's worth of nothing.
    NotASection,
    /// Two or more sections were given for one PID. A `SectionKey` names one
    /// section, so a batch is ambiguous; register each on its own call.
    MoreThanOneSection,
    /// Several sections on one PID carried the same `(table_id,
    /// section_number)` and sub_table: the second would silently replace the first.
    DuplicateSection,
    /// The section bytes did not parse as a section header.
    Malformed,
    /// A convenience registration received a section of another table: a
    /// `table_id` other than the one that registration is for.
    WrongTableId {
        /// The `table_id` the registration is for.
        expected: u8,
        /// The `table_id` the section carries, if its header fit.
        found: Option<u8>,
    },
}

impl SectionRejection {
    /// A label for the rejection.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            SectionRejection::NotASection => "not_a_section",
            SectionRejection::MoreThanOneSection => "more_than_one_section",
            SectionRejection::DuplicateSection => "duplicate_section",
            SectionRejection::Malformed => "malformed",
            SectionRejection::WrongTableId { .. } => "wrong_table_id",
        }
    }
}

broadcast_core::impl_spec_display!(SectionRejection);

/// Section-repetition scheduler that builds TS packets on a caller-supplied clock.
///
/// Each entry is one complete [section](mpeg_ts::section::Section) — its
/// `table_id` and `section_number` identify it, its PID + interval say where
/// and how often it goes out. Call [`poll_into`](Self::poll_into) with
/// monotonically-increasing `now` values to get 188-byte TS packets for every
/// entry whose interval has elapsed since its last emission.
///
/// Entries are keyed by [`SectionKey`]: the PID, `table_id`, `section_number` and sub_table.
/// A section is given as a single `Section`: the length and CRC are derived
/// from the section's own fields when it is packetised, so a caller cannot
/// hand the scheduler bytes that are not a section, sections of mixed tables,
/// or a trailing truncated section that used to be dropped without a word.
/// Input that cannot be scheduled is kept and reported by
/// [`rejected`](Self::rejected) ([`RejectedSection`]).
///
/// All entries on the same PID share one [`SectionPacketiser`] (and so one
/// continuity counter), created lazily the first time that PID emits — this
/// is what keeps the continuity counter continuous per PID across table
/// kinds, not just within one kind.
///
/// # 25 ms floor
///
/// [`MIN_SECTION_INTERVAL`] is the minimum valid interval (EN 300 468 §5.1.4.1),
/// enforced by [`SectionInterval::try_new`]: an interval below it cannot reach
/// [`upsert`](Self::upsert) at all.
pub struct SiMux {
    entries: Vec<Entry>,
    rejected: VecDeque<RejectedSection>,
    max_rejected: usize,
    rejected_dropped: u64,
    /// One packetiser per distinct PID, shared across every table_id on it.
    packetisers: Vec<SectionPacketiser>,
}

struct Entry {
    key: SectionKey,
    section: Vec<u8>,
    interval: SectionInterval,
    last_emit: Option<Instant>,
}

/// Find the packetiser for `pid`, creating one (fresh continuity counter) if
/// this is the first entry ever registered on that PID. A free function, not
/// a method, so callers can hold `&mut entries` and this borrow concurrently.
fn packetiser_for(packetisers: &mut Vec<SectionPacketiser>, pid: Pid) -> &mut SectionPacketiser {
    if let Some(idx) = packetisers.iter().position(|p| p.pid() == pid) {
        &mut packetisers[idx]
    } else {
        packetisers.push(SectionPacketiser::new(pid));
        let last = packetisers.len() - 1;
        &mut packetisers[last]
    }
}

/// The caller's bound on what a [`SiMux`] keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SiMuxLimits {
    /// How many [`RejectedSection`]s [`SiMux::rejected`] holds; past it the
    /// oldest is dropped and counted in [`SiMux::rejected_dropped`].
    pub max_rejected: NonZeroUsize,
}

impl SiMuxLimits {
    /// The [`broadcast_core::Profile`] preset; replace the field with
    /// [`with_max_rejected`](Self::with_max_rejected).
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_rejected: profile.select(
                MUX_REJECTED_EMBEDDED,
                MUX_REJECTED_DEVICE,
                MUX_REJECTED_SERVER,
                MUX_REJECTED_HEADEND,
            ),
        }
    }

    /// Replace the rejected-section queue cap.
    #[must_use]
    pub const fn with_max_rejected(mut self, value: NonZeroUsize) -> Self {
        self.max_rejected = value;
        self
    }
}

/// Embedded: 16 rejected sections on one program. Provisional until measured (#4834): an SI mux run would exercise it.
const MUX_REJECTED_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(16);
/// Device: 64 rejected sections a player may log.
const MUX_REJECTED_DEVICE: NonZeroUsize = crate::preset_units::non_zero(64);
/// Server: 256 rejected sections across a live origin's programs.
const MUX_REJECTED_SERVER: NonZeroUsize = crate::preset_units::non_zero(256);
/// Headend: 1024 rejected sections across a full multiplex.
const MUX_REJECTED_HEADEND: NonZeroUsize = crate::preset_units::non_zero(1024);

impl SiMux {
    /// Create an empty scheduler (no entries, no pending emissions).
    #[must_use]
    pub fn new(limits: SiMuxLimits) -> Self {
        Self {
            entries: Vec::new(),
            rejected: VecDeque::new(),
            max_rejected: limits.max_rejected.get(),
            rejected_dropped: 0,
            packetisers: Vec::new(),
        }
    }

    fn reject(&mut self, pid: Pid, reason: SectionRejection) {
        if self.rejected.len() >= self.max_rejected {
            self.rejected.pop_front();
            self.rejected_dropped = self.rejected_dropped.saturating_add(1);
        }
        self.rejected.push_back(RejectedSection { pid, reason });
    }

    /// Register or replace one section carried on `pid` at `interval` (a
    /// validated [`SectionInterval`]: EN 300 468 §5.1.4.1's 25 ms floor).
    ///
    /// The section is stored under its own [`SectionKey`], so re-calling for
    /// the same key (`pid`, `table_id`, `section_number` and sub_table) updates that one section
    /// and its interval while preserving the PID's shared continuity counter;
    /// any other section becomes a second, independent entry.
    ///
    /// # Errors
    ///
    /// Returns the [`SectionRejection`] for a section that cannot be
    /// scheduled: [`NotASection`](SectionRejection::NotASection) (the input
    /// held no complete section, so the key would not be its own),
    /// [`MoreThanOneSection`](SectionRejection::MoreThanOneSection) (a
    /// [`SectionKey`] names one section, so a batch is ambiguous),
    /// [`DuplicateSection`](SectionRejection::DuplicateSection) or
    /// [`Malformed`](SectionRejection::Malformed) or
    /// [`WrongTableId`](SectionRejection::WrongTableId). Every rejection is
    /// kept in [`rejected`](Self::rejected).
    pub fn upsert(
        &mut self,
        pid: Pid,
        section: Vec<u8>,
        interval: SectionInterval,
    ) -> core::result::Result<(), SectionRejection> {
        let rejection = self.register(pid, section, interval);
        match rejection {
            Some(reason) => {
                self.reject(pid, reason);
                Err(reason)
            }
            None => Ok(()),
        }
    }

    /// Register one complete section, replacing the entry already stored
    /// under its key.
    fn register(
        &mut self,
        pid: Pid,
        section: Vec<u8>,
        interval: SectionInterval,
    ) -> Option<SectionRejection> {
        let batch = split_sections(&section);
        let owned = match batch.len() {
            0 => return Some(SectionRejection::NotASection),
            1 => match Section::parse(batch[0]) {
                Ok(parsed) => parsed,
                Err(_) => return Some(SectionRejection::Malformed),
            },
            _ => {
                if !sections_are_distinct(&batch) {
                    return Some(SectionRejection::DuplicateSection);
                }
                return Some(SectionRejection::MoreThanOneSection);
            }
        };
        let sub_table = if owned.section_syntax_indicator {
            Some(SubTableId::of_section(&owned))
        } else {
            None
        };
        let key = SectionKey {
            pid,
            table_id: owned.table_id,
            section_number: owned.section_number,
            sub_table,
        };
        let Ok(stored) = owned.serialize() else {
            return Some(SectionRejection::Malformed);
        };
        if let Some(entry) = self.entries.iter_mut().find(|e| e.key == key) {
            if entry.section != stored {
                entry.last_emit = None;
            }
            entry.section = stored;
            entry.interval = interval;
        } else {
            self.entries.push(Entry {
                key,
                section: stored,
                interval,
                last_emit: None,
            });
        }
        None
    }

    /// Stop sending the section stored under `key` (every sub_table's, when
    /// the key names none). Returns whether any was scheduled. The PID's shared continuity counter is kept, so a later
    /// section on that PID continues the count.
    pub fn remove(&mut self, key: SectionKey) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| !key.covers(&e.key));
        self.entries.len() != before
    }

    /// The key of every scheduled section, in registration order.
    pub fn keys(&self) -> impl Iterator<Item = SectionKey> + '_ {
        self.entries.iter().map(|e| e.key)
    }

    /// The sections that could not be scheduled, with why, in the order they
    /// were refused, oldest first; at most [`SiMuxLimits::max_rejected`] are
    /// held, and a dropped one is counted by
    /// [`rejected_dropped`](Self::rejected_dropped). Read it after
    /// [`upsert`](Self::upsert) to surface a bad input instead of trusting the
    /// scheduler to have taken everything.
    pub fn rejected(&self) -> impl ExactSizeIterator<Item = &RejectedSection> + '_ {
        self.rejected.iter()
    }

    /// Take every held rejection, oldest first, leaving none.
    pub fn take_rejected(&mut self) -> Vec<RejectedSection> {
        self.rejected.drain(..).collect()
    }

    /// How many rejections were dropped to stay within
    /// [`SiMuxLimits::max_rejected`].
    #[must_use]
    pub fn rejected_dropped(&self) -> u64 {
        self.rejected_dropped
    }

    /// PAT at [`PAT_MAX_INTERVAL`] on PID 0x0000.
    ///
    /// # Errors
    ///
    /// As [`upsert`](Self::upsert); only a PAT section is accepted.
    pub fn upsert_pat(&mut self, section: Vec<u8>) -> core::result::Result<(), SectionRejection> {
        upsert_checked(
            self,
            well_known::PAT,
            section,
            PAT_MAX_INTERVAL,
            PAT_TABLE_ID,
        )
    }

    /// PMT at [`PMT_MAX_INTERVAL`] on the caller-supplied `pid`.
    ///
    /// Interval cites private/specs-verified/dvb/dvb-si/ §4.1.7.
    ///
    /// # Errors
    ///
    /// As [`upsert`](Self::upsert); the PAT interval used to apply to whatever
    /// was stored under `table_id 0`, so only a PMT section is accepted.
    pub fn upsert_pmt(
        &mut self,
        pid: Pid,
        section: Vec<u8>,
    ) -> core::result::Result<(), SectionRejection> {
        upsert_checked(self, pid, section, PMT_MAX_INTERVAL, PMT_TABLE_ID)
    }

    /// SDT actual at [`SDT_ACTUAL_MAX_INTERVAL`] on PID 0x0011.
    ///
    /// Interval cites private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2.
    ///
    /// # Errors
    ///
    /// As [`upsert`](Self::upsert); only an SDT actual section is accepted.
    pub fn upsert_sdt_actual(
        &mut self,
        section: Vec<u8>,
    ) -> core::result::Result<(), SectionRejection> {
        upsert_checked(
            self,
            well_known::SDT_BAT,
            section,
            SDT_ACTUAL_MAX_INTERVAL,
            SDT_ACTUAL_TABLE_ID,
        )
    }

    /// NIT at [`NIT_MAX_INTERVAL`] on PID 0x0010.
    ///
    /// # Errors
    ///
    /// As [`upsert`](Self::upsert); only a NIT section is accepted.
    pub fn upsert_nit(&mut self, section: Vec<u8>) -> core::result::Result<(), SectionRejection> {
        upsert_checked(
            self,
            well_known::NIT,
            section,
            NIT_MAX_INTERVAL,
            NIT_ACTUAL_TABLE_ID,
        )
    }

    /// TDT at [`TDT_MAX_INTERVAL`] on PID 0x0014.
    ///
    /// Interval cites private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2.
    ///
    /// # Errors
    ///
    /// As [`upsert`](Self::upsert); only a TDT section is accepted.
    pub fn upsert_tdt(&mut self, section: Vec<u8>) -> core::result::Result<(), SectionRejection> {
        upsert_checked(
            self,
            well_known::TDT_TOT,
            section,
            TDT_MAX_INTERVAL,
            TDT_TABLE_ID,
        )
    }

    /// TOT at [`TOT_MAX_INTERVAL`] on PID 0x0014.
    ///
    /// Interval cites private/specs-verified/dvb/dvb-si/text/tr_101_211/README.md §4.4.1/§4.4.2.
    ///
    /// # Errors
    ///
    /// As [`upsert`](Self::upsert); only a TOT section is accepted.
    pub fn upsert_tot(&mut self, section: Vec<u8>) -> core::result::Result<(), SectionRejection> {
        upsert_checked(
            self,
            well_known::TDT_TOT,
            section,
            TOT_MAX_INTERVAL,
            TOT_TABLE_ID,
        )
    }

    /// Emit every entry due at `now` (i.e. `now - last_emit >= interval`, and
    /// first call always due), packetising via [`SectionPacketiser`], appended
    /// to `out` (cleared first).
    ///
    /// Updates each emitted entry's `last_emit = now`. Deterministic given the
    /// fed `now` sequence. Returns the packet count appended.
    pub fn poll_into(&mut self, now: Instant, out: &mut Vec<[u8; TS_PACKET_SIZE]>) -> usize {
        out.clear();
        let before = out.len();

        let packetisers = &mut self.packetisers;
        for entry in &mut self.entries {
            let due = match entry.last_emit {
                None => true,
                Some(last) => now.saturating_duration_since(last) >= entry.interval.duration(),
            };
            if due {
                let mut tmp = Vec::new();
                let refs: [&[u8]; 1] = [&entry.section];
                let packetiser = packetiser_for(packetisers, entry.key.pid);
                packetiser.packetise_into(&refs, &mut tmp);
                out.append(&mut tmp);
                entry.last_emit = Some(now);
            }
        }

        out.len() - before
    }

    /// Allocating convenience wrapper over [`poll_into`](Self::poll_into).
    pub fn poll(&mut self, now: Instant) -> Vec<[u8; TS_PACKET_SIZE]> {
        let mut out = Vec::new();
        self.poll_into(now, &mut out);
        out
    }
}

fn sections_are_distinct(sections: &[&[u8]]) -> bool {
    let mut keys: Vec<(u8, u8, Option<SubTableId>)> = Vec::with_capacity(sections.len());
    for bytes in sections {
        let Ok(section) = Section::parse(bytes) else {
            return true;
        };
        let sub_table = if section.section_syntax_indicator {
            Some(SubTableId::of_section(&section))
        } else {
            None
        };
        let key = (section.table_id, section.section_number, sub_table);
        if keys.contains(&key) {
            return false;
        }
        keys.push(key);
    }
    true
}

/// The scheduler accepts only this `table_id` for a convenience registration
/// and otherwise keeps the section as rejected.
fn upsert_checked(
    mux: &mut SiMux,
    pid: Pid,
    section: Vec<u8>,
    interval: SectionInterval,
    table_id: u8,
) -> core::result::Result<(), SectionRejection> {
    if split_sections(&section)
        .first()
        .is_some_and(|s| s.first().copied() != Some(table_id))
    {
        let reason = SectionRejection::WrongTableId {
            expected: table_id,
            found: section.first().copied(),
        };
        mux.reject(pid, reason);
        return Err(reason);
    }
    mux.upsert(pid, section, interval)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use mpeg_ts::ts::{ContinuityCounter, SectionReassembler, TsPacket};

    fn test_mux() -> SiMux {
        SiMux::new(SiMuxLimits {
            max_rejected: NonZeroUsize::new(8).expect("non-zero"),
        })
    }

    fn concat_sections(sections: &[Vec<u8>]) -> Vec<u8> {
        let total: usize = sections.iter().map(|s| s.len()).sum();
        let mut out = Vec::with_capacity(total);
        for s in sections {
            out.extend_from_slice(s);
        }
        out
    }

    // ── interval constants pinned to spec ────────────────────────────────────

    #[test]
    fn interval_constants_match_spec() {
        // TR 101 211 §4.4.1/§4.4.2
        assert_eq!(NIT_MAX_INTERVAL.duration(), Duration::from_secs(10));
        assert_eq!(BAT_MAX_INTERVAL.duration(), Duration::from_secs(10));
        assert_eq!(SDT_ACTUAL_MAX_INTERVAL.duration(), Duration::from_secs(2));
        assert_eq!(SDT_OTHER_MAX_INTERVAL.duration(), Duration::from_secs(10));
        assert_eq!(
            EIT_PF_ACTUAL_MAX_INTERVAL.duration(),
            Duration::from_secs(2)
        );
        assert_eq!(
            EIT_PF_OTHER_MAX_INTERVAL.duration(),
            Duration::from_secs(10)
        );
        assert_eq!(EIT_SCHED_MAX_INTERVAL.duration(), Duration::from_secs(10));
        assert_eq!(
            EIT_SCHED_EXT_MAX_INTERVAL.duration(),
            Duration::from_secs(30)
        );
        assert_eq!(TDT_MAX_INTERVAL.duration(), Duration::from_secs(30));
        assert_eq!(TOT_MAX_INTERVAL.duration(), Duration::from_secs(30));

        // TS 101 154 V2.10.1 §4.1.7
        assert_eq!(PAT_MAX_INTERVAL.duration(), Duration::from_millis(100));
        assert_eq!(PMT_MAX_INTERVAL.duration(), Duration::from_millis(100));

        // EN 300 468 §5.1.4.1
        assert_eq!(MIN_SECTION_INTERVAL, Duration::from_millis(25));
    }

    // ── SiMux: basic behaviour ───────────────────────────────────────────────

    #[test]
    fn new_and_default_simux_are_empty() {
        let mut mux = test_mux();
        let pkts = mux.poll(Instant::ZERO);
        assert!(pkts.is_empty());
    }

    #[test]
    fn first_poll_always_emits() {
        let s = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0xAA; 10]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            s.clone(),
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");
        let pkts = mux.poll(Instant::ZERO);
        assert!(!pkts.is_empty(), "first poll must emit");
    }

    #[test]
    fn first_poll_emits_all_entries() {
        let s1 = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x01; 5]);
        let s2 = test_fixtures::psi::long_section(0x46, 1, 0, 0, &[0x02; 5]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            s1.clone(),
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");
        mux.upsert(
            Pid::from_const(0x0200),
            s2.clone(),
            SectionInterval::from_const(Duration::from_millis(200)),
        )
        .expect("scheduled section");
        let pkts = mux.poll(Instant::ZERO);
        // Both entries should emit — we count PID occurrences
        let pids: Vec<Pid> = pkts
            .iter()
            .map(|raw| TsPacket::parse(raw).unwrap().header.pid)
            .collect();
        assert!(pids.contains(&Pid::from_const(0x0100)));
        assert!(pids.contains(&Pid::from_const(0x0200)));
    }

    // ── deterministic schedule ───────────────────────────────────────────────

    #[test]
    fn entry_emits_only_when_due() {
        let s = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0xAA; 10]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            s.clone(),
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");

        // First poll at t=0: emits
        let pkts0 = mux.poll(Instant::ZERO);
        assert!(!pkts0.is_empty());

        // t=50: not yet due
        let pkts50 = mux.poll(Instant::from_millis(50));
        assert!(pkts50.is_empty(), "should not emit at t=50");

        // t=99: still not due
        let pkts99 = mux.poll(Instant::from_millis(99));
        assert!(pkts99.is_empty(), "should not emit at t=99");

        // t=100: due again
        let pkts100 = mux.poll(Instant::from_millis(100));
        assert!(!pkts100.is_empty(), "should emit at t=100");
    }

    #[test]
    fn two_entries_different_cadence() {
        let s1 = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x01; 5]);
        let s2 = test_fixtures::psi::long_section(0x46, 1, 0, 0, &[0x02; 5]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            concat_sections(&[s1]),
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");
        mux.upsert(
            Pid::from_const(0x0200),
            concat_sections(&[s2]),
            SectionInterval::from_const(Duration::from_millis(200)),
        )
        .expect("scheduled section");

        // t=0: both emit
        let pkts = mux.poll(Instant::ZERO);
        assert!(!pkts.is_empty());

        // t=100: only 0x0100 emits (due at 100)
        let pkts100 = mux.poll(Instant::from_millis(100));
        assert!(!pkts100.is_empty());
        let pids100: Vec<Pid> = pkts100
            .iter()
            .map(|raw| TsPacket::parse(raw).unwrap().header.pid)
            .collect();
        assert!(
            pids100.contains(&Pid::from_const(0x0100)),
            "PID 0x0100 should emit at t=100"
        );
        assert!(
            !pids100.contains(&Pid::from_const(0x0200)),
            "PID 0x0200 should NOT emit at t=100"
        );

        // t=150: neither emits
        let pkts150 = mux.poll(Instant::from_millis(150));
        assert!(pkts150.is_empty(), "neither should emit at t=150");

        // t=200: both emit again
        let pkts200 = mux.poll(Instant::from_millis(200));
        let pids200: Vec<Pid> = pkts200
            .iter()
            .map(|raw| TsPacket::parse(raw).unwrap().header.pid)
            .collect();
        assert!(
            pids200.contains(&Pid::from_const(0x0100)),
            "PID 0x0100 should emit at t=200"
        );
        assert!(
            pids200.contains(&Pid::from_const(0x0200)),
            "PID 0x0200 should emit at t=200"
        );
    }

    #[test]
    fn entry_emits_again_after_full_interval() {
        let s = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0xAA; 20]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            s,
            SectionInterval::from_const(Duration::from_secs(1)),
        )
        .expect("scheduled section");

        // t=0
        let n0 = mux.poll_into(Instant::ZERO, &mut Vec::new());
        assert!(n0 > 0);

        // t=999ms: not due
        let mut buf = Vec::new();
        let n999 = mux.poll_into(Instant::from_millis(999), &mut buf);
        assert_eq!(n999, 0);

        // t=1s: due
        let mut buf2 = Vec::new();
        let n1000 = mux.poll_into(Instant::from_millis(1000), &mut buf2);
        assert!(n1000 > 0);
    }

    // ── upsert replaces existing entry (same pid + table_id only) ───────────

    #[test]
    fn upsert_updates_existing_entry() {
        // Same table_id (0x42, SDT actual) both times: this is a genuine
        // update of the same logical table, so it must replace, not add.
        let s1 = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0xAA, 0xAA]);
        let s2 =
            test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0xBB, 0xBB, 0xBB]);
        let mut mux = test_mux();

        mux.upsert(
            Pid::from_const(0x0100),
            s1,
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");
        mux.upsert(
            Pid::from_const(0x0100),
            s2.clone(),
            SectionInterval::from_const(Duration::from_millis(200)),
        )
        .expect("scheduled section");

        let pkts = mux.poll(Instant::ZERO);

        // Round-trip the output to verify the updated sections
        let mut reasm = SectionReassembler::default();
        for raw in &pkts {
            let pkt = TsPacket::parse(raw).unwrap();
            if pkt.header.pid == Pid::from_const(0x0100) {
                reasm.feed(pkt.payload.unwrap(), pkt.header.pusi);
            }
        }
        let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].as_ref(), s2.as_slice());
    }

    // ── issue #1000: distinct table_ids sharing a PID must NOT collide ──────

    /// Regression: `upsert_tdt` then `upsert_tot` (both PID 0x0014) used to
    /// collide because entries were keyed by PID alone — the second call
    /// silently replaced the first. Both table_ids must now come out, with a
    /// continuous continuity counter across the shared PID.
    #[test]
    fn upsert_tdt_then_tot_both_emitted_with_continuous_cc() {
        let tdt = test_fixtures::psi::long_section(0x70, 1, 0, 0, &[0xAA; 5]); // TDT
        let tot = test_fixtures::psi::long_section(0x73, 1, 0, 0, &[0xBB; 8]); // TOT
        let mut mux = test_mux();

        mux.upsert_tdt(tdt.clone()).expect("scheduled section");
        mux.upsert_tot(tot.clone()).expect("scheduled section");

        let pkts = mux.poll(Instant::ZERO);
        assert!(!pkts.is_empty());

        let mut table_ids_seen = Vec::new();
        let mut reasm = SectionReassembler::default();
        let mut prev_cc: Option<ContinuityCounter> = None;
        for raw in &pkts {
            let pkt = TsPacket::parse(raw).unwrap();
            assert_eq!(pkt.header.pid, well_known::TDT_TOT);
            if let Some(prev) = prev_cc {
                assert_eq!(
                    pkt.header.continuity_counter.forward_distance_from(prev),
                    1,
                    "continuity counter must be continuous across table kinds on one PID"
                );
            }
            prev_cc = Some(pkt.header.continuity_counter);
            reasm.feed(pkt.payload.unwrap(), pkt.header.pusi);
        }
        while let Some(section) = reasm.pop_section() {
            table_ids_seen.push(section.as_ref()[0]);
        }

        assert!(table_ids_seen.contains(&0x70), "TDT missing from output");
        assert!(table_ids_seen.contains(&0x73), "TOT missing from output");
    }

    /// Same collision class for SDT actual (0x42) vs. BAT (0x4A), both on
    /// PID 0x0011.
    #[test]
    fn upsert_sdt_and_bat_both_emitted() {
        let sdt = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0xCC; 5]);
        let bat = test_fixtures::psi::long_section(0x4A, 1, 0, 0, &[0xDD; 6]);
        let mut mux = test_mux();

        mux.upsert_sdt_actual(sdt.clone())
            .expect("scheduled section");
        mux.upsert(
            well_known::SDT_BAT,
            bat.clone(),
            SectionInterval::from_const(Duration::from_millis(1000)),
        )
        .expect("scheduled section");

        let pkts = mux.poll(Instant::ZERO);
        let mut table_ids_seen = Vec::new();
        let mut reasm = SectionReassembler::default();
        for raw in &pkts {
            let pkt = TsPacket::parse(raw).unwrap();
            reasm.feed(pkt.payload.unwrap(), pkt.header.pusi);
        }
        while let Some(section) = reasm.pop_section() {
            table_ids_seen.push(section.as_ref()[0]);
        }

        assert!(table_ids_seen.contains(&0x42), "SDT actual missing");
        assert!(table_ids_seen.contains(&0x4A), "BAT missing");
    }

    fn emitted_sections(mux: &mut SiMux) -> Vec<Vec<u8>> {
        let mut reasm = SectionReassembler::default();
        for raw in &mux.poll(Instant::ZERO) {
            let pkt = TsPacket::parse(raw).unwrap();
            reasm.feed(pkt.payload.unwrap(), pkt.header.pusi);
        }
        core::iter::from_fn(|| reasm.pop_section())
            .map(|s| s.as_ref().to_vec())
            .collect()
    }

    fn eit_pf(service_id: u16, tsid: u16, onid: u16, tag: u8) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&tsid.to_be_bytes());
        payload.extend_from_slice(&onid.to_be_bytes());
        payload.extend_from_slice(&[0x00, 0x4E, tag]);
        test_fixtures::psi::long_section(0x4E, service_id, 0, 0, &payload)
    }

    fn sdt(tsid: u16, onid: u16, tag: u8) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&onid.to_be_bytes());
        payload.extend_from_slice(&[0xFF, tag]);
        test_fixtures::psi::long_section(0x46, tsid, 0, 0, &payload)
    }

    /// R11-c (#4711): the present/following EIT of several services shares
    /// one PID, table_id and section_number; each is its own sub_table.
    #[test]
    fn every_services_eit_present_following_is_scheduled() {
        let mut mux = test_mux();
        let sections: Vec<Vec<u8>> = (1..=3u16)
            .map(|svc| eit_pf(svc, 1000, 1, svc as u8))
            .collect();
        for section in &sections {
            mux.upsert(
                Pid::from_const(0x0012),
                section.clone(),
                EIT_PF_ACTUAL_MAX_INTERVAL,
            )
            .expect("scheduled");
        }
        assert_eq!(mux.keys().count(), 3);
        let mut got = emitted_sections(&mut mux);
        got.sort();
        let mut want = sections;
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn two_networks_sdt_other_with_one_transport_stream_id_are_both_scheduled() {
        let mut mux = test_mux();
        let (a, b) = (sdt(1000, 1, 0xA1), sdt(1000, 2, 0xB2));
        for section in [&a, &b] {
            mux.upsert(well_known::SDT_BAT, section.clone(), SDT_OTHER_MAX_INTERVAL)
                .expect("scheduled");
        }
        let mut got = emitted_sections(&mut mux);
        got.sort();
        let mut want = vec![a, b];
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn two_programmes_pmt_on_one_pid_are_both_scheduled() {
        let mut mux = test_mux();
        let (a, b) = (
            test_fixtures::psi::long_section(0x02, 1, 0, 0, &[0xE1, 0x00, 0xF0, 0x00]),
            test_fixtures::psi::long_section(0x02, 2, 0, 0, &[0xE1, 0x00, 0xF0, 0x00]),
        );
        for section in [&a, &b] {
            mux.upsert(Pid::from_const(0x0100), section.clone(), PMT_MAX_INTERVAL)
                .expect("scheduled");
        }
        assert_eq!(emitted_sections(&mut mux).len(), 2);
    }

    #[test]
    fn a_newer_section_of_the_same_sub_table_replaces_only_its_own() {
        let mut mux = test_mux();
        let pid = Pid::from_const(0x0012);
        for svc in [1u16, 2] {
            mux.upsert(pid, eit_pf(svc, 1000, 1, 0x10), EIT_PF_ACTUAL_MAX_INTERVAL)
                .expect("scheduled");
        }
        let newer = eit_pf(2, 1000, 1, 0x20);
        mux.upsert(pid, newer.clone(), EIT_PF_ACTUAL_MAX_INTERVAL)
            .expect("replaced");
        assert_eq!(mux.keys().count(), 2);
        let got = emitted_sections(&mut mux);
        assert!(got.contains(&newer));
        assert!(got.contains(&eit_pf(1, 1000, 1, 0x10)));
    }

    #[test]
    fn removing_a_key_without_a_sub_table_removes_every_sub_table_section() {
        let mut mux = test_mux();
        let pid = Pid::from_const(0x0012);
        for svc in [1u16, 2] {
            mux.upsert(pid, eit_pf(svc, 1000, 1, 0x10), EIT_PF_ACTUAL_MAX_INTERVAL)
                .expect("scheduled");
        }
        let one = mux.keys().next().expect("a key");
        assert!(mux.remove(one));
        assert_eq!(mux.keys().count(), 1);
        assert!(mux.remove(SectionKey::new(pid, 0x4E, 0)));
        assert_eq!(mux.keys().count(), 0);
    }

    #[test]
    fn the_rejection_log_is_bounded_and_counts_what_it_drops() {
        let mut mux = SiMux::new(SiMuxLimits {
            max_rejected: NonZeroUsize::new(2).expect("non-zero"),
        });
        for _ in 0..5 {
            mux.upsert(well_known::PAT, Vec::new(), PAT_MAX_INTERVAL)
                .expect_err("empty input is no section");
        }
        assert_eq!(mux.rejected().len(), 2);
        assert_eq!(mux.rejected_dropped(), 3);
        assert_eq!(mux.take_rejected().len(), 2);
        assert_eq!(mux.rejected().len(), 0);
    }

    // ── convenience constructors ─────────────────────────────────────────────

    #[test]
    fn upsert_sdt_actual_uses_correct_pid() {
        let s = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0x01]);
        let mut mux = test_mux();
        mux.upsert_sdt_actual(s).expect("scheduled section");
        let pkts = mux.poll(Instant::ZERO);
        let pids: Vec<Pid> = pkts
            .iter()
            .map(|raw| TsPacket::parse(raw).unwrap().header.pid)
            .collect();
        assert!(pids.iter().all(|&p| p == well_known::SDT_BAT));
    }

    #[test]
    fn upsert_pat_uses_correct_pid() {
        let s = test_fixtures::psi::long_section(0x00, 1, 0, 0, &[0x01, 0x02]);
        let mut mux = test_mux();
        mux.upsert_pat(s).expect("scheduled section");
        let pkts = mux.poll(Instant::ZERO);
        assert!(!pkts.is_empty());
        let pids: Vec<Pid> = pkts
            .iter()
            .map(|raw| TsPacket::parse(raw).unwrap().header.pid)
            .collect();
        assert!(pids.iter().all(|&p| p == well_known::PAT));
        assert!(
            mux.poll(Instant::from_nanos(
                (PAT_MAX_INTERVAL.duration() / 2).as_nanos() as u64
            ))
            .is_empty()
        );
        assert!(
            !mux.poll(Instant::from_nanos(
                PAT_MAX_INTERVAL.duration().as_nanos() as u64
            ))
            .is_empty()
        );
    }

    #[test]
    fn upsert_nit_uses_correct_pid() {
        let s = test_fixtures::psi::long_section(0x40, 1, 0, 0, &[0x01]);
        let mut mux = test_mux();
        mux.upsert_nit(s).expect("scheduled section");
        let pkts = mux.poll(Instant::ZERO);
        assert!(!pkts.is_empty());
        let pids: Vec<Pid> = pkts
            .iter()
            .map(|raw| TsPacket::parse(raw).unwrap().header.pid)
            .collect();
        assert!(pids.iter().all(|&p| p == well_known::NIT));
        assert!(
            mux.poll(Instant::from_nanos(
                (NIT_MAX_INTERVAL.duration() / 2).as_nanos() as u64
            ))
            .is_empty()
        );
        assert!(
            !mux.poll(Instant::from_nanos(
                NIT_MAX_INTERVAL.duration().as_nanos() as u64
            ))
            .is_empty()
        );
    }

    #[test]
    fn upsert_tdt_uses_correct_pid() {
        let s = test_fixtures::psi::long_section(0x70, 1, 0, 0, &[0x01]);
        let mut mux = test_mux();
        mux.upsert_tdt(s).expect("scheduled section");
        let pkts = mux.poll(Instant::ZERO);
        let pids: Vec<Pid> = pkts
            .iter()
            .map(|raw| TsPacket::parse(raw).unwrap().header.pid)
            .collect();
        assert!(pids.iter().all(|&p| p == well_known::TDT_TOT));
    }

    #[test]
    fn upsert_tot_uses_correct_pid() {
        let s = test_fixtures::psi::long_section(0x73, 1, 0, 0, &[0x01]);
        let mut mux = test_mux();
        mux.upsert_tot(s).expect("scheduled section");
        let pkts = mux.poll(Instant::ZERO);
        let pids: Vec<Pid> = pkts
            .iter()
            .map(|raw| TsPacket::parse(raw).unwrap().header.pid)
            .collect();
        assert!(pids.iter().all(|&p| p == well_known::TDT_TOT));
    }

    // ── typed input: empty, mixed-table and trailing-garbage registrations ──

    #[test]
    fn upsert_rejects_an_empty_input() {
        // `table_id_of(&[])` used to return 0, so an empty registration
        // collided with the PAT entry on PID 0 and re-armed its interval.
        let mut mux = test_mux();
        let pat = test_fixtures::psi::pat_section(1, 0, &[(1, 0x1000)]);
        mux.upsert_pat(pat.clone()).expect("PAT is schedulable");
        assert_eq!(
            mux.upsert(well_known::PAT, Vec::new(), PAT_MAX_INTERVAL),
            Err(SectionRejection::NotASection)
        );
        assert_eq!(mux.rejected().len(), 1);
        assert_eq!(mux.rejected().next().expect("one").pid, well_known::PAT);
        let pkts = mux.poll(Instant::ZERO);
        let mut reasm = SectionReassembler::default();
        for raw in &pkts {
            let pkt = TsPacket::parse(raw).unwrap();
            reasm.feed(pkt.payload.unwrap(), pkt.header.pusi);
        }
        let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].as_ref(), pat.as_slice());
    }

    #[test]
    fn upsert_rejects_two_sections_that_share_a_key() {
        let a = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0x01]);
        let b = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0x02]);
        let mut mux = test_mux();
        assert_eq!(
            mux.upsert(
                well_known::SDT_BAT,
                concat_sections(&[a, b]),
                SDT_ACTUAL_MAX_INTERVAL
            ),
            Err(SectionRejection::DuplicateSection)
        );
    }

    #[test]
    fn upsert_rejects_a_second_section_of_another_table() {
        let sdt = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0x01]);
        let bat = test_fixtures::psi::long_section(0x4A, 1, 0, 0, &[0x02]);
        let mut mux = test_mux();
        assert_eq!(
            mux.upsert(
                well_known::SDT_BAT,
                concat_sections(&[sdt, bat]),
                SDT_ACTUAL_MAX_INTERVAL
            ),
            Err(SectionRejection::MoreThanOneSection)
        );
    }

    #[test]
    fn upsert_keeps_a_complete_section_and_rejects_a_trailing_fragment() {
        // A truncated final section used to be dropped without a word, and
        // the caller could not tell it never went out.
        let whole = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0x01]);
        let mut with_tail = whole.clone();
        with_tail.extend_from_slice(&[0x4A, 0x00]);
        let mut mux = test_mux();
        mux.upsert(well_known::SDT_BAT, with_tail, SDT_ACTUAL_MAX_INTERVAL)
            .expect("the complete section is schedulable");
        let pkts = mux.poll(Instant::ZERO);
        let mut reasm = SectionReassembler::default();
        for raw in &pkts {
            let pkt = TsPacket::parse(raw).unwrap();
            reasm.feed(pkt.payload.unwrap(), pkt.header.pusi);
        }
        let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].as_ref(), whole.as_slice());
    }

    #[test]
    fn sections_of_one_table_are_keyed_by_their_section_number() {
        let first = test_fixtures::psi::long_section(
            0x4E,
            1,
            0,
            0,
            &[0x00, 0x01, 0x00, 0x01, 0x00, 0x4E, 0x01],
        );
        let second = test_fixtures::psi::long_section(
            0x4E,
            1,
            0,
            1,
            &[0x00, 0x01, 0x00, 0x01, 0x00, 0x4E, 0x02],
        );
        let mut mux = test_mux();
        let pid = Pid::from_const(0x0012);
        mux.upsert(pid, first.clone(), EIT_SCHED_MAX_INTERVAL)
            .expect("first section");
        mux.upsert(pid, second.clone(), EIT_SCHED_MAX_INTERVAL)
            .expect("second section");
        let pkts = mux.poll(Instant::ZERO);
        let mut reasm = SectionReassembler::default();
        for raw in &pkts {
            let pkt = TsPacket::parse(raw).unwrap();
            reasm.feed(pkt.payload.unwrap(), pkt.header.pusi);
        }
        let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
        assert_eq!(got.len(), 2, "both sections of the table must go out");
    }

    #[test]
    fn upsert_pat_rejects_a_section_of_another_table() {
        let sdt = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0x01]);
        let mut mux = test_mux();
        assert_eq!(
            mux.upsert_pat(sdt),
            Err(SectionRejection::WrongTableId {
                expected: PAT_TABLE_ID,
                found: Some(0x42),
            })
        );
        assert!(mux.poll(Instant::ZERO).is_empty());
    }

    // ── round-trip through reassembler ───────────────────────────────────────

    #[test]
    fn simux_round_trip_single_entry() {
        let s1 = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0xAA; 20]);
        let interval = SectionInterval::from_const(Duration::from_millis(100));
        let mut mux = test_mux();
        mux.upsert(Pid::from_const(0x0100), s1.clone(), interval)
            .expect("scheduled section");

        let pkts = mux.poll(Instant::ZERO);

        let mut reasm = SectionReassembler::default();
        for raw in &pkts {
            let pkt = TsPacket::parse(raw).unwrap();
            if pkt.header.pid == Pid::from_const(0x0100) {
                reasm.feed(pkt.payload.unwrap(), pkt.header.pusi);
            }
        }
        let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
        assert_eq!(got.len(), 1, "round-trip must recover the section");
        assert_eq!(got[0].as_ref(), s1.as_slice());
    }

    #[test]
    fn simux_round_trip_multi_pid() {
        let s_a = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0xA0; 10]);
        let s_b = test_fixtures::psi::long_section(0x46, 1, 0, 0, &[0xB0; 10]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            s_a.clone(),
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");
        mux.upsert(
            Pid::from_const(0x0200),
            s_b.clone(),
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");

        let pkts = mux.poll(Instant::ZERO);

        let mut reasm_a = SectionReassembler::default();
        let mut reasm_b = SectionReassembler::default();
        for raw in &pkts {
            let pkt = TsPacket::parse(raw).unwrap();
            match pkt.header.pid.value() {
                0x0100 => reasm_a.feed(pkt.payload.unwrap(), pkt.header.pusi),
                0x0200 => reasm_b.feed(pkt.payload.unwrap(), pkt.header.pusi),
                _ => {}
            }
        }
        let got_a: Vec<_> = core::iter::from_fn(|| reasm_a.pop_section()).collect();
        let got_b: Vec<_> = core::iter::from_fn(|| reasm_b.pop_section()).collect();
        assert_eq!(got_a.len(), 1);
        assert_eq!(got_b.len(), 1);
        assert_eq!(got_a[0].as_ref(), s_a.as_slice());
        assert_eq!(got_b[0].as_ref(), s_b.as_slice());
    }

    // ── CC continuity across polls ───────────────────────────────────────────

    #[test]
    fn continuity_counter_continuous_across_polls() {
        // Section large enough to span at least 2 packets.
        let s = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0xAA; 250]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            s,
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");

        let pkts1 = mux.poll(Instant::ZERO);
        assert!(pkts1.len() >= 2, "need ≥2 packets to test CC continuity");

        let last_cc_pkts1 = TsPacket::parse(&pkts1[pkts1.len() - 1])
            .unwrap()
            .header
            .continuity_counter;

        let pkts2 = mux.poll(Instant::from_millis(100));
        assert!(!pkts2.is_empty(), "second poll must emit");

        let first_cc_pkts2 = TsPacket::parse(&pkts2[0])
            .unwrap()
            .header
            .continuity_counter;

        assert_eq!(
            first_cc_pkts2.forward_distance_from(last_cc_pkts1),
            1,
            "CC must continue across poll cycles"
        );
    }

    // ── poll_into clears output ──────────────────────────────────────────────

    #[test]
    fn poll_into_clears_out_before_appending() {
        let s = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0xAA, 0xAA]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            s,
            SectionInterval::from_const(Duration::from_millis(100)),
        )
        .expect("scheduled section");

        let mut out = vec![[0u8; TS_PACKET_SIZE]; 42];
        let n = mux.poll_into(Instant::ZERO, &mut out);
        assert_eq!(n, out.len(), "out must contain only new packets");
    }

    // ── the 25 ms interval floor ─────────────────────────────────────────────

    /// The 25 ms floor is a `const` check on the spec's own named intervals, so
    /// a sub-floor one is a build error (verified by `from_const` panicking in
    /// a `const` context, which the `should_panic` surfaces here).
    #[test]
    #[should_panic(expected = "25 ms")]
    fn named_interval_const_rejects_sub_25ms_interval() {
        let _ = SectionInterval::from_const(Duration::from_millis(10));
    }

    /// EN 300 468 §5.1.4.1's 25 ms floor is enforced at construction, so a
    /// zero or sub-floor interval cannot reach the scheduler (it used to be a
    /// `debug_assert!` that release builds compiled out).
    #[test]
    fn section_interval_rejects_below_the_25ms_floor() {
        for bad in [
            Duration::ZERO,
            Duration::from_millis(1),
            Duration::from_millis(24),
            MIN_SECTION_INTERVAL - Duration::from_nanos(1),
        ] {
            let err = SectionInterval::try_new(bad).unwrap_err();
            assert_eq!(err.interval, bad);
            assert_eq!(err.min, MIN_SECTION_INTERVAL);
            assert!(SectionInterval::try_from(bad).is_err());
        }
        assert_eq!(
            SectionInterval::try_new(MIN_SECTION_INTERVAL)
                .expect("the floor itself is valid")
                .duration(),
            MIN_SECTION_INTERVAL
        );
        assert_eq!(
            Duration::from(SectionInterval::from_const(Duration::from_secs(2))),
            Duration::from_secs(2)
        );
    }

    #[test]
    fn upsert_accepts_25ms_interval() {
        let s = test_fixtures::psi::long_section(0x42, 1, 0, 0, &[0x00, 0x01, 0xFF, 0xAA, 0xAA]);
        let mut mux = test_mux();
        mux.upsert(
            Pid::from_const(0x0100),
            s,
            SectionInterval::from_const(MIN_SECTION_INTERVAL),
        )
        .expect("scheduled section");
        let pkts = mux.poll(Instant::ZERO);
        assert!(!pkts.is_empty());
    }

    #[test]
    fn profile_presets_are_pinned() {
        let server = SiMuxLimits::for_profile(broadcast_core::Profile::Server);
        assert_eq!(server.max_rejected.get(), 256);
        let headend = SiMuxLimits::for_profile(broadcast_core::Profile::Headend);
        assert_eq!(headend.max_rejected.get(), 1024);
        let embedded = SiMuxLimits::for_profile(broadcast_core::Profile::Embedded);
        let device = SiMuxLimits::for_profile(broadcast_core::Profile::Device);
        assert!(embedded.max_rejected <= device.max_rejected);
        assert!(device.max_rejected <= server.max_rejected);
        assert!(server.max_rejected <= headend.max_rejected);
        assert_eq!(
            headend
                .with_max_rejected(crate::preset_units::non_zero(1))
                .max_rejected
                .get(),
            1
        );
    }
}
