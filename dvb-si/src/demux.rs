//! [`SiDemux`] — PID-filtered, version-gated SI section pump.
//!
//! Feed 188-byte MPEG-TS packets in with [`SiDemux::feed`]; get back an
//! iterator of [`SectionEvent`]s — one per **changed** complete section.
//! The demux reassembles sections per PID (via
//! [`mpeg_ts::ts::SectionReassembler`]), validates the CRC of CRC-bearing
//! sections, and suppresses repeats through a version gate so that a steady
//! carousel of unchanging tables produces no events after the first.
//!
//! Events own their bytes ([`bytes::Bytes`]) and are therefore `'static` and
//! cheap to clone; typed views ([`SectionEvent::table_section`],
//! [`SectionEvent::parse`]) borrow the event lazily.
//!
//! ```
//! use broadcast_core::Serialize;
//! use dvb_si::demux::{SiDemux, SiDemuxConfig};
//! use dvb_si::tables::AnyTableSection;
//! use dvb_si::tables::pat::{PatSection, PatEntry};
//!
//! use mpeg_ts::pid::Pid;
//! const PMT_PID: Pid = Pid::from_const(0x0100);
//! const TS_SYNC_BYTE: u8 = 0x47;
//! const PAYLOAD_UNIT_START_INDICATOR: u8 = 0x40;
//! const PAT_PID_LOW_BYTE: u8 = 0x00;
//! const PAYLOAD_ONLY: u8 = 0x10;
//! const POINTER_FIELD_START: u8 = 0x00;
//! const STUFFING_BYTE: u8 = 0xFF;
//!
//! // Build one PAT section and wrap it in a single 188-byte TS packet so the
//! // example is self-contained. In real code `packet` comes from your source.
//! let pat = PatSection::new(1, 0, true, 0, 0, vec![PatEntry::new(1, PMT_PID)]);
//! let mut section = vec![0u8; pat.serialized_len()];
//! pat.serialize_into(&mut section).unwrap();
//! let mut packet = [STUFFING_BYTE; 188];
//! packet[0] = TS_SYNC_BYTE;
//! packet[1] = PAYLOAD_UNIT_START_INDICATOR;
//! packet[2] = PAT_PID_LOW_BYTE;
//! packet[3] = PAYLOAD_ONLY;
//! packet[4] = POINTER_FIELD_START;
//! packet[5..5 + section.len()].copy_from_slice(&section);
//!
//! let mut demux = SiDemux::new(SiDemuxConfig::for_profile(broadcast_core::Profile::Server).with_gate_capacity(core::num::NonZeroUsize::MAX));
//! let events: Vec<_> = demux.feed(&packet).collect();
//! assert_eq!(events.len(), 1);
//! match events[0].table_section() {
//!     Ok(AnyTableSection::PatSection(pat)) => {
//!         println!("PAT v{} on {}", events[0].version().unwrap_or(0), events[0].pid());
//!         assert_eq!(pat.entries[0].pid, PMT_PID);
//!     }
//!     other => panic!("expected PAT, got {other:?}"),
//! }
//! ```
//!
//! # Version gate
//!
//! Each `(pid, table_id, table_id_extension, section_number,
//! current_next_indicator)` tuple is packed into a `u64` key, so a current
//! and a next version of the same section (ETSI EN 300 468 §5.1.4) each keep
//! their own entry and a steady carousel that alternates them is not
//! re-emitted every cycle. The stored value is a change detector:
//!
//! - **Long-form** sections (`section_syntax_indicator == 1`, plus the TOT
//!   exception) carry a 5-bit `version_number` and a trailing CRC-32 — the
//!   gate stores `(version, crc32)`. A repeat with the same version *and* CRC
//!   is suppressed.
//! - **Short-form** sections without a CRC (TDT/RST/ST/DIT) have no version;
//!   the gate stores a CRC-32 *computed over the whole section* purely as a
//!   change hash. `table_id_extension` and `section_number` collapse to 0 in
//!   the key.
//!
//! The gate is bounded (see [`SiDemuxConfig::for_profile`]) and its
//! eviction is **per PID**: when a new key needs room, the oldest key of the
//! PID occupying the most of the gate goes first, and a PID that is already
//! over its equal share pays for its own keys. A single PID flooding distinct
//! `(table_id_extension, section_number)` keys therefore cannot evict a
//! legitimate PID's entries and make its unchanged repeats look changed —
//! which is what the old single global FIFO did, charging every victim to
//! whichever PID had been admitted first.
//!
//! # CRC policy
//!
//! CRC-bearing sections (every long-form section, plus the short-form TOT
//! which uniquely carries a CRC — ETSI EN 300 468 §5.2.6) are validated
//! before gating. Failures are dropped and counted in
//! [`Stats::crc_failures`]; they are never emitted and never update the gate.
//! TDT carries no CRC and is therefore never dropped for CRC reasons.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use bytes::Bytes;

use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{SectionReassembler, TsPacket};

/// table_id of the Program Association Table (PAT) — followed for PMT PIDs.
const PAT_TABLE_ID: u8 = 0x00;
/// table_id of the Time Offset Table — short-form (SSI=0) yet CRC-bearing.
const TOT_TABLE_ID: u8 = 0x73;
/// Minimum bytes required to read a section header (table_id + length field).
const MIN_SECTION_LEN: usize = 3;
/// Long-form extension header bytes (after the 3-byte common header).
const LONG_FORM_EXTRA: usize = 5;
/// `current_next_indicator` bit in the long-form version byte.
const CURRENT_NEXT_MASK: u8 = 0x01;
/// Gate-key bit position of `current_next_indicator` (above the 8-bit
/// `section_number` field at bit 37).
/// A gate key: the packed `(pid, table_id, extension, section_number,
/// current_next)` tuple and the SDT/EIT qualifier ([`GateQualifier`]).
type GateKey = (u64, u32);

/// The identifying fields an SDT or EIT carries beyond the generic header
/// (see [`crate::sub_table`]), packed `transport_stream_id << 16 | original_network_id`;
/// zero for any other table.
type GateQualifier = u32;

const QUALIFIER_TSID_SHIFT: u32 = 16;

const KEY_CURRENT_NEXT_SHIFT: u32 = 45;
/// Gate-key bit position of `table_id_extension` / `section_number`.
const KEY_EXT_SHIFT: u32 = 21;
const KEY_SECTION_NUMBER_SHIFT: u32 = 37;
/// Gate-key bit position of `table_id`.
const KEY_TABLE_ID_SHIFT: u32 = 13;
/// Offset of `section_number` within a long-form section.
const SECTION_NUMBER_OFFSET: usize = 6;
/// Offset of `last_section_number` within a long-form section.
const LAST_SECTION_NUMBER_OFFSET: usize = 7;
/// Trailing CRC-32 length.
const CRC_LEN: usize = 4;
/// What the section CRC_32 protects, named in a mismatch.
const SECTION_CRC_WHAT: &str = "section";
/// Offset of the byte carrying `section_syntax_indicator`.
const SYNTAX_INDICATOR_OFFSET: usize = 1;
/// `section_syntax_indicator` bit in the length byte.
const SECTION_SYNTAX_INDICATOR: u8 = 0x80;
/// Offset of the high byte of `table_id_extension`.
const TABLE_ID_EXTENSION_HIGH_OFFSET: usize = 3;
/// Offset of the low byte of `table_id_extension`.
const TABLE_ID_EXTENSION_LOW_OFFSET: usize = 4;
/// Offset of the version byte.
const VERSION_OFFSET: usize = 5;
/// `version_number` occupies the top 5 bits of its byte.
const VERSION_SHIFT: u32 = 1;
/// 5-bit `version_number` mask.
const VERSION_MASK: u8 = 0x1F;

/// One complete, changed SI section. Owns its bytes — `'static`, cheap clone.
///
/// A `SectionEvent` is only ever constructed for a section that
/// (a) is at least 3 bytes long, and (b) if it carries a CRC, passed CRC
/// validation. So [`SectionEvent::crc_ok`] is always `true` and
/// [`SectionEvent::table_id`] never panics.
#[derive(Debug, Clone)]
pub struct SectionEvent {
    pid: Pid,
    bytes: Bytes,
}

impl SectionEvent {
    /// PID this section was carried on.
    #[must_use]
    pub fn pid(&self) -> Pid {
        self.pid
    }

    /// The full section bytes (header included, CRC included if present).
    #[must_use]
    pub fn bytes(&self) -> &Bytes {
        &self.bytes
    }

    /// The `table_id` (byte 0). Never panics — events are only built for
    /// sections of at least 3 bytes.
    #[must_use]
    pub fn table_id(&self) -> u8 {
        self.bytes[0]
    }

    /// True when this section uses the long-form syntax
    /// (`section_syntax_indicator == 1`).
    #[must_use]
    fn is_long_form(&self) -> bool {
        (self.bytes[SYNTAX_INDICATOR_OFFSET] & SECTION_SYNTAX_INDICATOR) != 0
    }

    /// 5-bit `version_number`, or `None` for short-form sections (which carry
    /// no version field). Note the TOT, despite being short-form, has no
    /// version field either, so this is `None` for it.
    #[must_use]
    pub fn version(&self) -> Option<u8> {
        if self.is_long_form() && self.bytes.len() > VERSION_OFFSET {
            Some((self.bytes[VERSION_OFFSET] >> VERSION_SHIFT) & VERSION_MASK)
        } else {
            None
        }
    }

    /// 16-bit `table_id_extension`, or `None` for short-form sections.
    #[must_use]
    pub fn table_id_extension(&self) -> Option<u16> {
        if self.is_long_form() && self.bytes.len() > TABLE_ID_EXTENSION_LOW_OFFSET {
            Some(
                ((self.bytes[TABLE_ID_EXTENSION_HIGH_OFFSET] as u16) << u8::BITS)
                    | self.bytes[TABLE_ID_EXTENSION_LOW_OFFSET] as u16,
            )
        } else {
            None
        }
    }

    /// `section_number`, or `None` for short-form sections.
    #[must_use]
    pub fn section_number(&self) -> Option<u8> {
        if self.is_long_form() && self.bytes.len() > SECTION_NUMBER_OFFSET {
            Some(self.bytes[SECTION_NUMBER_OFFSET])
        } else {
            None
        }
    }

    /// Always `true`: events are emitted only after CRC validation (or for
    /// CRC-less short-form sections, where there is nothing to validate).
    #[must_use]
    pub fn crc_ok(&self) -> bool {
        true
    }

    /// Typed table-section view (lazy, borrows this event's bytes).
    ///
    /// # Errors
    /// Propagates the parse error from the dispatched table-section type.
    pub fn table_section(&self) -> crate::Result<crate::tables::AnyTableSection<'_>> {
        crate::tables::AnyTableSection::parse(&self.bytes)
    }

    /// Type-keyed view: `event.parse::<EitSection>()`.
    ///
    /// # Errors
    /// Propagates `T::parse` errors.
    pub fn parse<'s, T: crate::traits::TableDef<'s>>(&'s self) -> crate::Result<T> {
        <T as broadcast_core::Parse>::parse(&self.bytes)
    }
}

/// Section statistics, monotonically accumulated across `feed` calls.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// TS packets fed (every `feed` call increments this).
    pub packets: u64,
    /// Complete sections produced by the reassemblers (pre-gate, pre-CRC).
    pub sections_completed: u64,
    /// Sections emitted as events (changed, valid).
    pub emitted: u64,
    /// Sections suppressed by the version gate (unchanged repeats).
    pub suppressed: u64,
    /// Structurally invalid (sub-3-byte; cannot occur from the in-crate
    /// reassembler) and CRC-failed sections share this counter. Sections are
    /// dropped before emission; the gate is never updated for them.
    pub crc_failures: u64,
    /// TS packets that failed to parse (bad sync byte, too short).
    pub malformed_packets: u64,
    /// Gate entries evicted because the gate was at capacity (charged to the
    /// PID occupying the most of the gate — see
    /// [`SiDemuxConfig::for_profile`]).
    pub gate_evictions: u64,
}

/// What the gate remembers for one key, to decide "changed?".
#[derive(Clone, Copy, PartialEq, Eq)]
struct GateEntry {
    /// Long-form version_number, or 0 for short-form (unused there).
    version: u8,
    /// CRC-32 over the whole section — the change hash. For long-form this is
    /// the trailing CRC; for short-form it is computed over all bytes.
    crc: u32,
}

/// Configuration captured by [`SiDemuxConfig`].
struct Config {
    follow_pat: bool,
    emit_repeats: bool,
    gate_capacity: usize,
}

/// Embedded: 4096 gate keys for one program's SI. Measured (#4834): exercised on a real fixture by the Embedded harness.
const DEMUX_GATE_EMBEDDED: NonZeroUsize = crate::preset_units::non_zero(4096);
/// Device: 8192 gate keys for one service's tables.
const DEMUX_GATE_DEVICE: NonZeroUsize = crate::preset_units::non_zero(8192);
/// Server: 16 384 gate keys across a live origin's programs.
const DEMUX_GATE_SERVER: NonZeroUsize = crate::preset_units::non_zero(16_384);
/// Headend: 65 536 gate keys, the production value.
const DEMUX_GATE_HEADEND: NonZeroUsize = crate::preset_units::non_zero(65_536);

/// Configuration for [`SiDemux`]: [`SiDemuxConfig::for_profile`] plus `with_*`
/// setters, applied with [`SiDemux::new`].
///
/// The gate capacity has no default: the caller states how many distinct gate
/// keys it can afford. Other defaults: `follow_pat = true`,
/// `dvb_si_pids = true`, `emit_repeats = false`.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiDemuxConfig {
    follow_pat: bool,
    dvb_si_pids: bool,
    emit_repeats: bool,
    gate_capacity: NonZeroUsize,
    extra_pids: Vec<Pid>,
}

impl SiDemuxConfig {
    /// A configuration retaining at most `gate_capacity` distinct gate keys.
    /// At capacity the oldest key of the PID occupying the most of the gate
    /// is evicted, and a PID already over its equal share
    /// (`capacity / PIDs with entries`) pays first.
    ///
    /// The capacity is a [`NonZeroUsize`], so a gate that retains nothing is
    /// unrepresentable; `NonZeroUsize::MAX` states no bound.
    #[must_use]
    pub(crate) fn new(gate_capacity: NonZeroUsize) -> Self {
        Self {
            follow_pat: true,
            dvb_si_pids: true,
            emit_repeats: false,
            gate_capacity,
            extra_pids: Vec::new(),
        }
    }

    /// The most section keys the version gate keeps.
    #[must_use]
    pub fn gate_capacity(&self) -> NonZeroUsize {
        self.gate_capacity
    }

    /// When `true` (default), an emitted (changed) PAT auto-adds each
    /// programme's PMT PID to the watch set.
    #[must_use]
    pub fn with_follow_pat(mut self, on: bool) -> Self {
        self.follow_pat = on;
        self
    }

    /// When `true` (default), pre-populate the watch set with the well-known
    /// DVB/MPEG-2 SI PIDs (PAT, CAT, NIT, SDT/BAT, EIT, RST, TDT/TOT, SAT).
    #[must_use]
    pub fn with_dvb_si_pids(mut self, on: bool) -> Self {
        self.dvb_si_pids = on;
        self
    }

    /// Add a PID to the watch set (additive; may be called repeatedly).
    #[must_use]
    pub fn with_pid(mut self, pid: Pid) -> Self {
        self.extra_pids.push(pid);
        self
    }

    /// When `true`, emit every complete valid section, bypassing the version
    /// gate's suppression (the gate is still updated). Default `false`.
    #[must_use]
    pub fn with_emit_repeats(mut self, on: bool) -> Self {
        self.emit_repeats = on;
        self
    }

    /// A configuration with the [`broadcast_core::Profile`] gate capacity.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self::new(profile.select(
            DEMUX_GATE_EMBEDDED,
            DEMUX_GATE_DEVICE,
            DEMUX_GATE_SERVER,
            DEMUX_GATE_HEADEND,
        ))
    }

    /// Replace the gate capacity.
    #[must_use]
    pub fn with_gate_capacity(mut self, value: NonZeroUsize) -> Self {
        self.gate_capacity = value;
        self
    }
}

/// PID-filtered, version-gated SI section demultiplexer.
///
/// See the [module docs](crate::demux) for the gate and CRC policies.
pub struct SiDemux {
    pids: BTreeMap<Pid, SectionReassembler>,
    // A `BTreeMap` (no hasher at all, so `no_std`+`alloc` needs no hash-map
    // dependency): the gate costs ~20-110 ns per section for 200..65k keys,
    // against microseconds of CRC-32 + reassembly per section (#1189).
    gate: BTreeMap<GateKey, GateEntry>,
    // FIFO admission order per PID, so an eviction can be charged to the PID
    // that is occupying the most of the gate rather than to whichever
    // legitimate PID happened to be admitted first.
    gate_order: BTreeMap<Pid, VecDeque<GateKey>>,
    cfg: Config,
    stats: Stats,
    scratch: Vec<SectionEvent>,
    completed_scratch: Vec<Bytes>,
    /// PIDs that must stay watched regardless of PAT churn: the well-known
    /// DVB/MPEG-2 SI PIDs (if `dvb_si_pids`) and every caller-supplied
    /// `.pid(...)`. `follow_pat`'s PAT-driven add/remove never touches these.
    protected_pids: BTreeSet<Pid>,
    /// PMT PIDs currently watched because the last-followed PAT named them,
    /// so a later PAT version that drops a programme can stop watching its
    /// PMT PID instead of leaving it watched forever (r02-W8).
    pmt_pids: BTreeSet<Pid>,
    /// `(transport_stream_id, version_number)` of the PAT whose sections are
    /// being accumulated in `pat_sections`.
    pat_generation: Option<(u16, u8, bool)>,
    /// PMT PIDs named by each section (keyed by `section_number`) of the
    /// current PAT generation.
    pat_sections: BTreeMap<u8, BTreeSet<Pid>>,
}

impl SiDemux {
    /// A demux carrying `config`, with its watch set already populated.
    #[must_use]
    pub fn new(config: SiDemuxConfig) -> Self {
        let mut pids: BTreeMap<Pid, SectionReassembler> = BTreeMap::new();
        let mut protected_pids: BTreeSet<Pid> = BTreeSet::new();
        if config.dvb_si_pids {
            use mpeg_ts::pid::well_known as wk;
            for pid in [
                wk::PAT,
                wk::CAT,
                wk::NIT,
                wk::SDT_BAT,
                wk::EIT,
                wk::RST,
                wk::TDT_TOT,
                wk::SAT,
            ] {
                pids.entry(pid).or_default();
                protected_pids.insert(pid);
            }
        }
        for p in config.extra_pids {
            pids.entry(p).or_default();
            protected_pids.insert(p);
        }
        SiDemux {
            pids,
            gate: BTreeMap::new(),
            gate_order: BTreeMap::new(),
            cfg: Config {
                follow_pat: config.follow_pat,
                emit_repeats: config.emit_repeats,
                gate_capacity: config.gate_capacity.get(),
            },
            stats: Stats::default(),
            scratch: Vec::new(),
            completed_scratch: Vec::new(),
            protected_pids,
            pmt_pids: BTreeSet::new(),
            pat_generation: None,
            pat_sections: BTreeMap::new(),
        }
    }

    /// Accumulated statistics.
    #[must_use]
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Feed one 188-byte TS packet. Infallible: malformed packets are counted
    /// in [`Stats::malformed_packets`], not raised. Returns an iterator over
    /// the changed sections this packet completed.
    pub fn feed(&mut self, packet: &[u8]) -> impl Iterator<Item = SectionEvent> + '_ {
        self.scratch.clear();
        self.stats.packets += 1;

        match TsPacket::parse(packet) {
            Err(_) => self.stats.malformed_packets += 1,
            Ok(ts) => {
                let pid = ts.header.pid;
                let payload = ts.payload.unwrap_or(&[]);
                // Single map lookup: feed and drain every section this packet
                // completed while holding the reassembler borrow, then process
                // them after the borrow ends (`consider` may insert new PMT
                // PIDs into the map, so it cannot run while the borrow is live).
                // A non-watched PID costs exactly one lookup and stops here;
                // `completed` does not allocate until a section actually pops.
                let mut completed = core::mem::take(&mut self.completed_scratch);
                if let Some(reasm) = self.pids.get_mut(&pid) {
                    match ts.payload {
                        Some(_) => reasm.feed_with_continuity(
                            payload,
                            ts.header.pusi,
                            ts.header.continuity_counter,
                            ts.adaptation_field()
                                .and_then(|r| r.ok())
                                .map(|af| af.discontinuity_indicator)
                                .unwrap_or(false),
                        ),
                        None => reasm.feed(payload, ts.header.pusi),
                    }
                    while let Some(section) = reasm.pop_section() {
                        completed.push(section);
                    }
                }
                self.stats.sections_completed += completed.len() as u64;
                for section in completed.drain(..) {
                    self.consider(pid, section);
                }
                self.completed_scratch = completed;
            }
        }

        self.scratch.drain(..)
    }

    /// Gate + CRC + (maybe) push to scratch. Handles PAT-follow on emit.
    fn consider(&mut self, pid: Pid, section: Bytes) {
        // Guard: sub-3-byte sections cannot carry a header. The reassembler
        // should never emit one (it needs >= 3 bytes to know `expected`), but
        // guard defensively and count it as a CRC failure bucket — it is a
        // structurally invalid section, dropped without emission.
        if section.len() < MIN_SECTION_LEN {
            self.stats.crc_failures += 1;
            return;
        }

        let table_id = section[0];
        let long_form = (section[SYNTAX_INDICATOR_OFFSET] & SECTION_SYNTAX_INDICATOR) != 0;
        // The TOT is short-form by its SSI bit but uniquely carries a CRC.
        let has_crc = long_form || table_id == TOT_TABLE_ID;

        // CRC policy: validate CRC-bearing sections before gating.
        if has_crc
            && !matches!(
                broadcast_common::crc32_mpeg2::verify_trailer(&section, SECTION_CRC_WHAT),
                Some(Ok(()))
            )
        {
            self.stats.crc_failures += 1;
            return;
        }

        let (ext, section_number, version, current, change_crc) =
            if long_form && section.len() >= MIN_SECTION_LEN + LONG_FORM_EXTRA + CRC_LEN {
                let ext = ((section[TABLE_ID_EXTENSION_HIGH_OFFSET] as u16) << u8::BITS)
                    | section[TABLE_ID_EXTENSION_LOW_OFFSET] as u16;
                let version = (section[VERSION_OFFSET] >> VERSION_SHIFT) & VERSION_MASK;
                let current = section[VERSION_OFFSET] & CURRENT_NEXT_MASK != 0;
                let section_number = section[SECTION_NUMBER_OFFSET];
                // For long-form the trailing CRC already uniquely fingerprints the
                // payload; reuse it as the change hash.
                let (_, crc_bytes) = section.split_last_chunk::<CRC_LEN>().unwrap();
                let crc = u32::from_be_bytes(*crc_bytes);
                (ext, section_number, version, current, crc)
            } else {
                // Short-form (incl. TOT and any malformed long-form that slipped
                // the size check above): no version, ext/section_number = 0,
                // change detector is a CRC over all the section bytes.
                (
                    0u16,
                    0u8,
                    0u8,
                    true,
                    broadcast_common::crc32_mpeg2::compute(&section),
                )
            };

        let key = (pid.value() as u64)
            | ((table_id as u64) << KEY_TABLE_ID_SHIFT)
            | ((ext as u64) << KEY_EXT_SHIFT)
            | ((section_number as u64) << KEY_SECTION_NUMBER_SHIFT)
            | (u64::from(current) << KEY_CURRENT_NEXT_SHIFT);

        let qualifier: GateQualifier =
            if long_form && section.len() >= MIN_SECTION_LEN + LONG_FORM_EXTRA + CRC_LEN {
                let payload = &section[MIN_SECTION_LEN + LONG_FORM_EXTRA..section.len() - CRC_LEN];
                crate::sub_table::SubTableQualifier::of(table_id, payload).map_or(0, |q| {
                    u32::from(q.transport_stream_id.unwrap_or(0)) << QUALIFIER_TSID_SHIFT
                        | u32::from(q.original_network_id)
                })
            } else {
                0
            };
        let key = (key, qualifier);

        let entry = GateEntry {
            version,
            crc: change_crc,
        };

        let changed = match self.gate.get(&key) {
            Some(prev) => *prev != entry,
            None => true,
        };

        // Update the gate (per-PID FIFO eviction at capacity for newly-seen
        // keys).
        let is_new = !self.gate.contains_key(&key);
        if is_new {
            if self.gate.len() >= self.cfg.gate_capacity {
                self.evict_one(pid);
            }
            self.gate_order.entry(pid).or_default().push_back(key);
        }
        match self.gate.entry(key) {
            alloc::collections::btree_map::Entry::Occupied(mut oe) => {
                *oe.get_mut() = entry;
            }
            alloc::collections::btree_map::Entry::Vacant(ve) => {
                ve.insert(entry);
            }
        }

        if changed || self.cfg.emit_repeats {
            let event = SectionEvent {
                pid,
                bytes: section,
            };
            // PAT-follow happens on an emitted (changed) PAT only.
            if self.cfg.follow_pat
                && changed
                && current
                && table_id == PAT_TABLE_ID
                && pid == mpeg_ts::pid::well_known::PAT
            {
                self.follow_pat(&event);
            }
            self.stats.emitted += 1;
            self.scratch.push(event);
        } else {
            self.stats.suppressed += 1;
        }
    }

    /// Evict one gate entry to make room for a new key from `pid`.
    ///
    /// The victim is the oldest key of the PID occupying the most of the gate,
    /// preferring `pid` itself when it already holds more than its equal share
    /// (`capacity / PIDs with entries`). A source flooding distinct section
    /// keys on one PID therefore evicts its own entries once it is over its
    /// share, instead of the global-FIFO behaviour where the flood's *newest*
    /// keys pushed out a legitimate PID's older entries and made unchanged
    /// repeats re-emit as "changed".
    fn evict_one(&mut self, pid: Pid) {
        let pids = self.gate_order.len().max(1);
        let share = self.cfg.gate_capacity / pids;
        let incoming = self.gate_order.get(&pid).map_or(0, VecDeque::len);
        let victim = self
            .gate_order
            .iter()
            .map(|(&candidate, queue)| (candidate, queue.len()))
            .filter(|(candidate, _)| *candidate != pid || incoming > share)
            .max_by_key(|&(candidate, len)| (len, candidate == pid))
            .or_else(|| {
                // One PID with no one to charge but itself: it still pays.
                self.gate_order
                    .iter()
                    .map(|(&candidate, queue)| (candidate, queue.len()))
                    .max_by_key(|&(candidate, len)| (len, candidate == pid))
            })
            .map(|(candidate, _)| candidate);
        let Some(victim) = victim else {
            return;
        };
        let Some(queue) = self.gate_order.get_mut(&victim) else {
            return;
        };
        let Some(old) = queue.pop_front() else {
            return;
        };
        if queue.is_empty() {
            self.gate_order.remove(&victim);
        }
        self.gate.remove(&old);
        self.stats.gate_evictions += 1;
    }

    /// Drop what the version gate remembers of `pid`, so a section returning
    /// on it is emitted as new.
    fn forget_gate(&mut self, pid: Pid) {
        if let Some(keys) = self.gate_order.remove(&pid) {
            for key in keys {
                self.gate.remove(&key);
            }
        }
    }

    /// Parse a *current* PAT section on PID 0 and register each programme's
    /// PMT PID with a fresh reassembler. A PAT may span several sections
    /// (ISO/IEC 13818-1 §2.4.4.3), so the followed set is the union over every
    /// section of the current `(transport_stream_id, version_number)`; a
    /// previously-followed PMT PID is dropped (r02-W8) only once all sections
    /// of the new version have been seen, and never if it is a `protected_pid`
    /// (a well-known SI PID or a caller-supplied `.pid(...)`). Parse failures
    /// are silently ignored — a malformed PAT that nonetheless passed CRC is
    /// implausible, and we never panic.
    fn follow_pat(&mut self, event: &SectionEvent) {
        use crate::tables::pat::PatSection;
        use broadcast_core::Parse;
        let bytes = &event.bytes;
        if bytes.len() < MIN_SECTION_LEN + LONG_FORM_EXTRA + CRC_LEN {
            return;
        }
        let Ok(pat) = PatSection::parse(bytes) else {
            return;
        };
        // Only a current PAT changes the followed PMT PIDs; a next PAT
        // must not touch the accumulator.
        if !pat.current_next_indicator {
            return;
        }
        let generation = (
            pat.transport_stream_id,
            pat.version_number,
            pat.current_next_indicator,
        );
        if self.pat_generation != Some(generation) {
            self.pat_generation = Some(generation);
            self.pat_sections.clear();
        }
        let section_pids: BTreeSet<Pid> = pat
            .entries
            .iter()
            .filter(|e| e.program_number != 0)
            .map(|e| e.pid)
            .collect();
        for &pid in &section_pids {
            self.pids.entry(pid).or_default();
        }
        self.pat_sections
            .insert(bytes[SECTION_NUMBER_OFFSET], section_pids);
        let last_section = bytes[LAST_SECTION_NUMBER_OFFSET];
        let complete = (0..=last_section).all(|n| self.pat_sections.contains_key(&n));
        let mut union: BTreeSet<Pid> = self.pat_sections.values().flatten().copied().collect();
        if complete {
            let dropped: Vec<Pid> = self
                .pmt_pids
                .difference(&union)
                .copied()
                .filter(|pid| !self.protected_pids.contains(pid))
                .collect();
            for old_pid in dropped {
                self.pids.remove(&old_pid);
                self.forget_gate(old_pid);
            }
            self.pmt_pids = union;
        } else {
            union.extend(self.pmt_pids.iter().copied());
            self.pmt_pids = union;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mpeg_ts::ts::TS_PACKET_SIZE;
    use test_fixtures::psi::{long_section, pat_section, pmt_section, ts_packet};

    /// A gate capacity of zero retains nothing, so with the old `usize` setter
    /// `gate_capacity(0)` behaved as capacity 1 (an entry was stored, then
    /// evicted on the next insert). The capacity is now a `NonZeroUsize`:
    /// `with_gate_capacity(NonZeroUsize::new(0)..)` does not type-check, and the only representable capacities are >= 1.
    #[test]
    fn gate_capacity_cannot_be_zero() {
        assert!(NonZeroUsize::new(0).is_none());
        let cfg = SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
            .with_gate_capacity(NonZeroUsize::MIN);
        let mut demux = SiDemux::new(cfg);
        let pat = pat_section(0x0001, 0, &[(1, 0x0100)]);
        assert_eq!(demux.feed(&ts_packet(0x0000, &pat)).count(), 1);
        assert_eq!(demux.stats().gate_evictions, 0);
    }

    /// A PID flooding distinct section keys must not churn a legitimate
    /// PID's gate entries out: while the flood keeps exceeding its share,
    /// an unchanged repeat on the other PID stays suppressed (audit a20-46).
    /// The old single global FIFO evicted the legitimate entry first — it was
    /// the oldest — so its repeat re-emitted as "changed".
    #[test]
    fn a_flooding_pid_evicts_its_own_keys_before_another_pids() {
        const CAPACITY: usize = 8;
        const LEGIT_PID: u16 = 0x0100;
        const FLOOD_PID: u16 = 0x0200;
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(NonZeroUsize::new(CAPACITY).expect("a non-zero gate capacity"))
                .with_dvb_si_pids(false)
                .with_pid(Pid::from_const(LEGIT_PID))
                .with_pid(Pid::from_const(FLOOD_PID)),
        );
        let legit = long_section(
            crate::tables::eit::TABLE_ID_PF_ACTUAL,
            0x0001,
            0,
            0,
            &[0xAA],
        );
        assert_eq!(
            demux.feed(&ts_packet(LEGIT_PID, &legit)).count(),
            1,
            "the legitimate section emits the first time"
        );

        for ext in 0..(CAPACITY as u16 * 3) {
            let flood = long_section(crate::tables::eit::TABLE_ID_PF_ACTUAL, ext, 0, 0, &[0xAA]);
            demux.feed(&ts_packet(FLOOD_PID, &flood)).for_each(drop);
        }
        assert!(
            demux.stats().gate_evictions > 0,
            "the flood must have pushed the gate to capacity"
        );

        assert_eq!(
            demux.feed(&ts_packet(LEGIT_PID, &legit)).count(),
            0,
            "the legitimate PID's unchanged repeat must still be suppressed"
        );
        assert!(
            demux.gate.len() <= CAPACITY,
            "the gate must stay bounded under the flood, holds {}",
            demux.gate.len()
        );
    }

    /// The `with_*` setters carry through to the created demux: a config with
    /// the DVB SI PIDs off and one extra PID watches only that PID, and one
    /// with repeat emission on re-emits an unchanged section.
    #[test]
    fn config_setters_reach_the_created_demux() {
        let pkt = ts_packet(
            crate::tables::eit::PID.value(),
            &long_section(
                crate::tables::eit::TABLE_ID_PF_ACTUAL,
                0x0001,
                0,
                1,
                &[0xAA],
            ),
        );
        let mut quiet = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX)
                .with_dvb_si_pids(false)
                .with_emit_repeats(true)
                .with_pid(crate::tables::eit::PID),
        );
        assert_eq!(quiet.feed(&pkt).count(), 1);
        assert_eq!(quiet.feed(&pkt).count(), 1, "repeats are emitted");

        let mut elsewhere = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX)
                .with_dvb_si_pids(false),
        );
        assert_eq!(elsewhere.feed(&pkt).count(), 0, "EIT PID not watched");
    }

    #[test]
    fn pat_emits_once_suppresses_repeat_reemits_on_version_change() {
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );

        let pat_v0 = pat_section(0x0001, 0, &[(1, 0x0100)]);
        let pat_v1 = pat_section(0x0001, 1, &[(1, 0x0100)]);

        let pkt_v0 = ts_packet(0x0000, &pat_v0);
        let pkt_v1 = ts_packet(0x0000, &pat_v1);

        let n0: Vec<_> = demux.feed(&pkt_v0).collect();
        assert_eq!(n0.len(), 1, "PAT v0 should emit one event");
        assert_eq!(n0[0].table_id(), 0x00);
        assert_eq!(n0[0].version(), Some(0));

        let n1: Vec<_> = demux.feed(&pkt_v0).collect();
        assert_eq!(n1.len(), 0, "repeat PAT should be suppressed");

        let n2: Vec<_> = demux.feed(&pkt_v1).collect();
        assert_eq!(n2.len(), 1, "PAT v1 should re-emit");
        assert_eq!(n2[0].version(), Some(1));

        let s = demux.stats();
        assert_eq!(s.sections_completed, 3);
        assert_eq!(s.emitted, 2);
        assert_eq!(s.suppressed, 1);
        assert_eq!(s.crc_failures, 0);
    }

    #[test]
    fn follow_pat_registers_pmt_pid_and_emits_typed_pmt() {
        use crate::tables::AnyTableSection;
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );

        // PAT maps programme 1 -> PMT on PID 0x0100.
        let pat = pat_section(0x0001, 0, &[(1, 0x0100)]);
        let pat_evts: Vec<_> = demux.feed(&ts_packet(0x0000, &pat)).collect();
        assert_eq!(pat_evts.len(), 1);

        // Before follow, a PMT packet on 0x0100 would be ignored. After the
        // PAT was emitted, 0x0100 is watched.
        let pmt = pmt_section(1, 0, 0x0100);
        let pmt_evts: Vec<_> = demux.feed(&ts_packet(0x0100, &pmt)).collect();
        assert_eq!(pmt_evts.len(), 1, "PMT on the followed PID should emit");
        assert_eq!(pmt_evts[0].pid(), Pid::from_const(0x0100));
        match pmt_evts[0].table_section().unwrap() {
            AnyTableSection::PmtSection(p) => assert_eq!(p.program_number, 1),
            other => panic!("expected PmtSection, got {other:?}"),
        }
    }

    /// Regression for r02-W8: a PAT version change that moves a programme's
    /// PMT PID must stop watching the old PID, not leave it registered
    /// forever.
    #[test]
    fn follow_pat_stops_watching_pmt_pid_dropped_by_a_later_pat_version() {
        use crate::tables::AnyTableSection;
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );

        // v0: programme 1 -> PMT on 0x0100.
        let pat_v0 = pat_section(0x0001, 0, &[(1, 0x0100)]);
        demux.feed(&ts_packet(0x0000, &pat_v0)).for_each(drop);

        // v1: programme 1 moves to PMT PID 0x0200.
        let pat_v1 = pat_section(0x0001, 1, &[(1, 0x0200)]);
        demux.feed(&ts_packet(0x0000, &pat_v1)).for_each(drop);

        // A stale PMT still arriving on the old PID (0x0100) must no longer
        // be watched/emitted.
        let stale_pmt = pmt_section(1, 0, 0x0100);
        let stale_evts: Vec<_> = demux.feed(&ts_packet(0x0100, &stale_pmt)).collect();
        assert_eq!(stale_evts.len(), 0, "stale PMT PID must no longer emit");

        // The new PMT PID (0x0200) is watched.
        let new_pmt = pmt_section(1, 0, 0x0200);
        let new_evts: Vec<_> = demux.feed(&ts_packet(0x0200, &new_pmt)).collect();
        assert_eq!(new_evts.len(), 1, "new PMT PID must emit");
        match new_evts[0].table_section().unwrap() {
            AnyTableSection::PmtSection(p) => assert_eq!(p.program_number, 1),
            other => panic!("expected PmtSection, got {other:?}"),
        }
    }

    /// Two networks' SDT-other sections share a PID, `table_id`,
    /// `transport_stream_id` and section number; the gate keeps them apart, so
    /// a repeat of either is suppressed instead of the pair re-emitting each
    /// other as "changed".
    #[test]
    fn two_networks_sdt_sections_do_not_flap_the_gate() {
        let sdt = |onid: u16, tag: u8| {
            let mut payload = onid.to_be_bytes().to_vec();
            payload.extend_from_slice(&[0xFF, tag]);
            long_section(0x46, 1000, 0, 0, &payload)
        };
        let (a, b) = (sdt(1, 0xA1), sdt(2, 0xB2));
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );
        for section in [&a, &b] {
            assert_eq!(demux.feed(&ts_packet(0x0011, section)).count(), 1);
        }
        for section in [&a, &b, &a, &b] {
            assert_eq!(
                demux.feed(&ts_packet(0x0011, section)).count(),
                0,
                "an unchanged repeat is suppressed"
            );
        }
    }

    /// R11-e (#4711): a PMT PID the PAT dropped and later lists again starts
    /// with no memory of what it carried, so the returning programme's
    /// unchanged PMT is emitted again.
    #[test]
    fn a_programme_the_pat_dropped_and_re_adds_emits_its_unchanged_pmt_again() {
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );
        let pmt = pmt_section(1, 0, 0x0100);

        demux
            .feed(&ts_packet(0x0000, &pat_section(0x0001, 0, &[(1, 0x0100)])))
            .for_each(drop);
        assert_eq!(demux.feed(&ts_packet(0x0100, &pmt)).count(), 1);
        assert_eq!(
            demux.feed(&ts_packet(0x0100, &pmt)).count(),
            0,
            "an unchanged PMT is suppressed while the programme stays"
        );

        demux
            .feed(&ts_packet(0x0000, &pat_section(0x0001, 1, &[(2, 0x0200)])))
            .for_each(drop);
        demux
            .feed(&ts_packet(0x0000, &pat_section(0x0001, 2, &[(1, 0x0100)])))
            .for_each(drop);
        assert_eq!(
            demux.feed(&ts_packet(0x0100, &pmt)).count(),
            1,
            "the returning programme's unchanged PMT is emitted again"
        );
    }

    /// Regression for r02-W8: a PID watched for another reason (a
    /// well-known SI PID, or a caller's explicit `.pid(...)`) must stay
    /// watched even if it happens to coincide with a PMT PID a later PAT
    /// version drops.
    #[test]
    fn follow_pat_never_drops_a_protected_pid() {
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX)
                .with_pid(Pid::from_const(0x0100)),
        );

        let pat_v0 = pat_section(0x0001, 0, &[(1, 0x0100)]);
        demux.feed(&ts_packet(0x0000, &pat_v0)).for_each(drop);
        let pat_v1 = pat_section(0x0001, 1, &[(1, 0x0200)]);
        demux.feed(&ts_packet(0x0000, &pat_v1)).for_each(drop);

        // 0x0100 was also added explicitly via `.pid(...)`, so it must
        // still be watched even though the PAT no longer names it.
        let pmt = pmt_section(1, 0, 0x0100);
        let evts: Vec<_> = demux.feed(&ts_packet(0x0100, &pmt)).collect();
        assert_eq!(evts.len(), 1, "explicitly-added PID must stay watched");
    }

    #[test]
    fn corrupted_crc_sdt_dropped_and_counted() {
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );
        // SDT actual = table_id 0x42, carried on SDT_BAT pid 0x0011.
        let mut sdt = long_section(0x42, 0x0001, 0, 0, &[0xDE, 0xAD, 0xBE, 0xEF]);
        // Corrupt a payload byte AFTER the CRC was computed.
        sdt[8] ^= 0xFF;
        let evts: Vec<_> = demux.feed(&ts_packet(0x0011, &sdt)).collect();
        assert_eq!(evts.len(), 0, "corrupted SDT must not emit");
        let s = demux.stats();
        assert_eq!(s.crc_failures, 1);
        assert_eq!(s.emitted, 0);
        assert_eq!(s.sections_completed, 1);
    }

    #[test]
    fn gate_capacity_evicts_fifo_and_reemits() {
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(NonZeroUsize::new(2).unwrap()),
        );

        // Three distinct EIT sections (table_id 0x4E) by table_id_extension,
        // all on the EIT pid 0x0012.
        let a = long_section(0x4E, 0x0001, 0, 0, &[0x01]);
        let b = long_section(0x4E, 0x0002, 0, 0, &[0x02]);
        let c = long_section(0x4E, 0x0003, 0, 0, &[0x03]);

        assert_eq!(demux.feed(&ts_packet(0x0012, &a)).count(), 1);
        assert_eq!(demux.feed(&ts_packet(0x0012, &b)).count(), 1);
        // Inserting c evicts a (the oldest).
        assert_eq!(demux.feed(&ts_packet(0x0012, &c)).count(), 1);
        assert_eq!(demux.stats().gate_evictions, 1);

        // a was evicted -> re-feeding it re-emits (treated as newly seen).
        assert_eq!(demux.feed(&ts_packet(0x0012, &a)).count(), 1);
    }

    #[test]
    fn garbage_packet_counted_no_panic() {
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );
        let garbage = [0x00u8; TS_PACKET_SIZE]; // bad sync byte
        let evts: Vec<_> = demux.feed(&garbage).collect();
        assert_eq!(evts.len(), 0);
        assert_eq!(demux.stats().malformed_packets, 1);
        assert_eq!(demux.stats().packets, 1);
    }

    #[test]
    fn emit_repeats_bypasses_suppression() {
        let mut demux = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX)
                .with_emit_repeats(true),
        );
        let pat = pat_section(0x0001, 0, &[(1, 0x0100)]);
        let pkt = ts_packet(0x0000, &pat);
        assert_eq!(demux.feed(&pkt).count(), 1);
        assert_eq!(demux.feed(&pkt).count(), 1, "emit_repeats re-emits");
        assert_eq!(demux.stats().suppressed, 0);
        assert_eq!(demux.stats().emitted, 2);
    }

    #[test]
    fn a_next_pat_does_not_change_the_followed_pmt_pids() {
        use crate::tables::pat::{PatEntry, PatSection};
        use broadcast_core::Serialize;
        use mpeg_ts::pid::Pid;

        fn pat_bytes(v: u8, cur: bool, sn: u8, last: u8, pid: u16) -> Vec<u8> {
            let pat = PatSection::new(
                0x1111,
                v,
                cur,
                sn,
                last,
                vec![PatEntry::new(sn as u16 + 1, Pid::from_wire_masked(pid))],
            );
            let mut b = vec![0u8; pat.serialized_len()];
            pat.serialize_into(&mut b).unwrap();
            b
        }

        let mut d = SiDemux::new(
            SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
                .with_gate_capacity(core::num::NonZeroUsize::MAX),
        );
        d.feed(&ts_packet(0, &pat_bytes(0, true, 0, 1, 0x0100)))
            .for_each(drop);
        d.feed(&ts_packet(0, &pat_bytes(0, true, 1, 1, 0x0101)))
            .for_each(drop);

        // A "next" PAT (current_next=0), different version, single section.
        d.feed(&ts_packet(0, &pat_bytes(1, false, 0, 0, 0x0300)))
            .for_each(drop);

        for &p in &[0x0100u16, 0x0101] {
            let sec = pmt_section(1, 0, 0x0111);
            let evts: Vec<_> = d.feed(&ts_packet(p, &sec)).collect();
            assert_eq!(
                evts.len(),
                1,
                "PMT 0x{:04X} should stay followed after next PAT",
                p
            );
        }
    }

    #[test]
    fn profile_presets_are_pinned() {
        let server = SiDemuxConfig::for_profile(broadcast_core::Profile::Server);
        assert_eq!(server.gate_capacity.get(), 16_384);
        let headend = SiDemuxConfig::for_profile(broadcast_core::Profile::Headend);
        assert_eq!(headend.gate_capacity.get(), 65_536);
        let embedded = SiDemuxConfig::for_profile(broadcast_core::Profile::Embedded);
        let device = SiDemuxConfig::for_profile(broadcast_core::Profile::Device);
        assert!(embedded.gate_capacity <= device.gate_capacity);
        assert!(device.gate_capacity <= server.gate_capacity);
        assert!(server.gate_capacity <= headend.gate_capacity);
        assert_eq!(
            headend
                .with_gate_capacity(crate::preset_units::non_zero(1))
                .gate_capacity
                .get(),
            1
        );
    }
}
