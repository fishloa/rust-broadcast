//! Foreign-clock PES PTS repair (#5083).
//!
//! Some broadcasters' teletext, subtitle or data inserters stamp the PES
//! packets' PTS on their own clock: frequency-locked to the programme's system
//! time base, but never set to it. On RAI 1 the teletext PTS sit a constant
//! 36111.04 s ahead of the programme PCR, so no player can present them. This
//! component puts them back on the programme's clock.
//!
//! # What it reads and what it never touches
//!
//! The component follows the PAT and each PMT on the PIDs the PAT names
//! (ISO/IEC 13818-1 §2.4.4.4, §2.4.4.9, sections reassembled across packets)
//! to learn, for every programme, its `PCR_PID` and which of its elementary
//! streams are subtitle, teletext, VBI or private-data PES: stream type `0x1D`
//! (ISO/IEC 14496-17 text), or stream type `0x06` (PES private data) whose
//! `ES_info` loop carries a subtitling descriptor (ETSI EN 300 468 §6.2.41,
//! tag `0x59`, the DVB bitmap subtitle carriage of ETSI EN 300 743), a
//! teletext descriptor (§6.2.43, tag `0x56`, the EBU teletext carriage of
//! ETSI EN 300 472), a VBI data descriptor (§6.2.47, tag `0x45`) or a VBI
//! teletext descriptor (§6.2.46, tag `0x46`). Every other PID is passed
//! through; video and audio are never eligible. The PCR reference for a PID
//! is always the `PCR_PID` of the programme whose PMT lists that PID, never
//! another programme's.
//!
//! # Lock, rewrite, re-learn
//!
//! Each packet advances a packet counter. A PCR on a programme's `PCR_PID`
//! (27 MHz base and extension, ISO/IEC 13818-1 §2.4.2.2, §2.4.3.5) is an
//! anchor; the programme's PCR at any packet position is the latest anchor
//! extrapolated by the rate between the last two anchors, reduced to its
//! 90 kHz base (§2.4.3.7). Before two anchors are seen the PCR is unknown and
//! the PES packets pass through; after a time-base reset the last rate
//! measured before the reset carries the first new anchor until a second one
//! arrives.
//!
//! At each PES start (PUSI with `packet_start_code_prefix` `00 00 01`,
//! §2.4.3.6) on an eligible PID, the PES header's `PTS` (and its `DTS`, when
//! `PTS_DTS_flags` is `11`) is compared with that PCR, wrap-safely through
//! [`broadcast_common::clock33`]:
//!
//! - While no lock is held, a PTS within `plausibility` of the PCR is
//!   plausible and passes untouched. A PTS outside it locks the PID:
//!   `offset = PTS - PCR`, reported as [`ForeignPtsEvent::Locked`].
//! - While locked, each PES PTS is rewritten to `PTS - offset + lead` (a DTS
//!   is shifted by the same amount), so the inserter's own spacing is kept
//!   and the rewritten PTS sits `lead` ahead of the programme PCR. The first
//!   PES that locks the PID is rewritten too: it is the first one the
//!   component can correct. The residual (the rewritten PTS against the
//!   target `PCR + lead`) must stay within `drift`. The target includes
//!   `lead`, so `drift` bounds the error against it, not against the raw
//!   PCR: `lead` may be larger than `drift` without re-learning on every
//!   PES. An in-drift PES resets the out-of-drift count.
//! - A PES whose residual leaves `drift` is rewritten with the OLD offset
//!   while the component counts consecutive out-of-drift PES. Inserters send
//!   pages with variable lead, so one early or late page must not re-base
//!   every following line: `relearn_after` consecutive ones confirm a new
//!   offset (the median of their deltas), reported as
//!   [`ForeignPtsEvent::Relearned`]. `relearn_after` of 0 or 1 re-learns on
//!   the first out-of-drift PES.
//! - A `discontinuity_indicator` on the programme's PCR PID (§2.4.3.5), or an
//!   unflagged PCR step outside `pcr_jump`, starts a new PCR time base: the
//!   old anchors are dropped and each lock is released
//!   ([`ForeignPtsEvent::Released`]) until a PES start after the break locks
//!   again ([`ForeignPtsEvent::Locked`], not `Relearned`). The PCR after the
//!   break is extrapolated from the first new anchor at the rate measured
//!   before it, so a PES between the first and second new PCRs is already
//!   rewritten.
//!
//! # The wire
//!
//! Only the 5 `PTS` bytes, and the 5 `DTS` bytes when present, are replaced;
//! everything else in the packet (adaptation field, continuity counter,
//! header length, payload) stays byte-identical. A field is re-encoded with
//! [`broadcast_common::clock33::pack_marked_with`], preserving its marker and
//! prefix bits. A PES header whose `PTS` field does not lie wholly inside the
//! PUSI packet is passed through and reported
//! ([`ForeignPtsEvent::Unrewritable`]); nothing is buffered.
//!
//! # Hot path
//!
//! [`ForeignPtsRestamp::observe`] takes a shared immutable packet (the way a
//! fan-out server holds its buffers) and returns `None` for every packet that
//! needs no change, with no allocation. Only a PES start on a locked PID
//! returns `Some(PtsRewrite)`, which knows its byte offsets and writes them
//! with [`PtsRewrite::apply`]. [`ForeignPtsRestamp::process`] is `observe`
//! followed by `apply` for callers that own their buffer.
//!
//! # Spec
//!
//! ISO/IEC 13818-1 (= ITU-T H.222.0) §2.4.2.2 (system clock and PCR),
//! §2.4.3.5 (adaptation field, `discontinuity_indicator`, PCR encoding),
//! §2.4.3.6 (`PES_packet_header`, `PTS_DTS_flags`), §2.4.3.7 (`PTS`/`DTS`
//! 33-bit timestamps, Table 2-21); §2.4.4.4 (PAT), §2.4.4.9 (PMT); ETSI
//! EN 300 472 (EBU teletext in MPEG-2 TS), ETSI EN 300 743 (DVB bitmap
//! subtitles), ETSI EN 300 468 §6.2.41/§6.2.43/§6.2.46/§6.2.47 (descriptors).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use mpeg_ts::ts::SectionReassembler;

use broadcast_common::clock33::{
    MARKED_FIELD_LEN, Marked, PCR_WRAP_27MHZ, add_signed, pack_marked_with, pcr_forward_distance,
    pcr_signed_distance, signed_distance, unpack_marked,
};
use broadcast_core::traits::Parse;
use dvb_si::tables::pat::PatSection;
use dvb_si::tables::pmt::{PmtSection, StreamType};
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TsHeader};

const PES_START_CODE_PREFIX: [u8; 3] = [0x00, 0x00, 0x01];
const PES_FLAGS_OFFSET: usize = 7;
const PES_HEADER_LENGTH_OFFSET: usize = 8;
const PES_OPTIONAL_HEADER_START: usize = 9;
const PES_PTS_DTS_LEN: usize = 5;
const PES_PTS_DTS_PAIR_LEN: usize = PES_PTS_DTS_LEN * 2;
const PES_PTS_DTS_FLAGS_MASK: u8 = 0xC0;
const PES_PTS_DTS_FLAGS_PTS_ONLY: u8 = 0x80;
const PES_PTS_DTS_FLAGS_PTS_DTS: u8 = 0xC0;

const TS_PAYLOAD_START: usize = 4;
const TS_PACKET_HEADER_LEN: usize = 4;
const TS_PID_HIGH_MASK: u8 = 0x1F;
const TS_PID_HIGH_SHIFT: u16 = 8;
const TS_PID_LOW_OFFSET: usize = 2;

const TELETEXT_DESCRIPTOR_TAG: u8 = dvb_si::descriptors::teletext::TAG;
const SUBTITLING_DESCRIPTOR_TAG: u8 = dvb_si::descriptors::subtitling::TAG;
const VBI_DATA_DESCRIPTOR_TAG: u8 = dvb_si::descriptors::vbi_data::TAG;
const VBI_TELETEXT_DESCRIPTOR_TAG: u8 = dvb_si::descriptors::vbi_teletext::TAG;
const TIMED_TEXT_STREAM_TYPE: u8 = 0x1D;
const PAT_PID_VALUE: u16 = 0;
/// Largest confirmation count the pending delta window holds (a caller asking
/// for more confirms after this many).
const MAX_PENDING_DELTAS: usize = 32;
const MEDIAN_DIVISOR: usize = 2;

/// The caller's bounds for [`ForeignPtsRestamp`]. Every one is required; the
/// type has no `Default` and the library chooses no number.
///
/// # Example
/// ```
/// use ts_fix::ForeignPtsBounds;
///
/// // A PTS more than 2 s from the PCR is a foreign clock; rewritten to sit
/// // 0.2 s ahead of it; the lock holds while the rewritten PTS stays within
/// // 0.1 s of that target (PCR + lead).
/// let bounds = ForeignPtsBounds::new(180_000, 18_000, 9_000, 90_000, 3);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForeignPtsBounds {
    /// How far a PES PTS may sit from the programme PCR (90 kHz ticks, signed)
    /// and still be called plausible. A first PTS beyond this locks the PID.
    /// It must sit well above legitimate subtitle lead: DVB subtitles are
    /// often sent 1-3 s early, and for a broadcast feed tens of seconds (e.g.
    /// 30 s) is a sensible choice. The library picks no number.
    pub plausibility: i64,
    /// Where the rewritten PTS is placed relative to the programme PCR
    /// (90 kHz ticks, signed).
    pub lead: i64,
    /// The largest distance (90 kHz ticks) between the rewritten PTS and its
    /// target `PCR + lead` that keeps the lock. It bounds the error against
    /// the target, not the raw PCR, so it may be smaller than `lead`.
    pub drift: i64,
    /// The largest forward PCR step (90 kHz ticks) treated as an ordinary
    /// step; a larger step without `discontinuity_indicator` starts a new PCR
    /// time base, releasing each lock ([`ForeignPtsEvent::Released`]); the
    /// next implausible PES locks again ([`ForeignPtsEvent::Locked`]).
    pub pcr_jump: u64,
    /// How many consecutive out-of-drift PES confirm a new offset. While the
    /// count is below this, the old lock is kept and every PES is still
    /// rewritten with the OLD offset; an in-drift PES resets the count. On
    /// confirmation the new offset is the median of the deltas seen. `0` or
    /// `1` behaves like no hysteresis: the first out-of-drift PES re-learns.
    pub relearn_after: u32,
}

impl ForeignPtsBounds {
    /// Bounds, every one the caller's.
    #[must_use]
    pub const fn new(
        plausibility: i64,
        lead: i64,
        drift: i64,
        pcr_jump: u64,
        relearn_after: u32,
    ) -> Self {
        Self {
            plausibility,
            lead,
            drift,
            pcr_jump,
            relearn_after,
        }
    }

    /// This value with the plausibility bound replaced.
    #[must_use]
    pub const fn with_plausibility(mut self, plausibility: i64) -> Self {
        self.plausibility = plausibility;
        self
    }

    /// This value with the lead replaced.
    #[must_use]
    pub const fn with_lead(mut self, lead: i64) -> Self {
        self.lead = lead;
        self
    }

    /// This value with the drift bound replaced.
    #[must_use]
    pub const fn with_drift(mut self, drift: i64) -> Self {
        self.drift = drift;
        self
    }

    /// This value with the PCR-jump bound replaced.
    #[must_use]
    pub const fn with_pcr_jump(mut self, pcr_jump: u64) -> Self {
        self.pcr_jump = pcr_jump;
        self
    }

    /// This value with the re-learn confirmation count replaced.
    #[must_use]
    pub const fn with_relearn_after(mut self, relearn_after: u32) -> Self {
        self.relearn_after = relearn_after;
        self
    }
}

/// Why a PID's lock was re-learned.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelearnReason {
    /// The rewritten PTS left the caller's drift bound of its target
    /// (`PCR + lead`) for `relearn_after` consecutive PES.
    Drift,
}

impl RelearnReason {
    /// A short label for the reason.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Drift => "drift",
        }
    }
}

broadcast_core::impl_spec_display!(RelearnReason);

/// Why a PES PTS field could not be rewritten.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnrewritableReason {
    /// The PES header, or the `PTS` (or `DTS`) field, is not wholly inside the
    /// PUSI packet.
    PtsFieldSplit,
    /// The TS header, adaptation field or PES header cannot be walked.
    MalformedHeader,
}

impl UnrewritableReason {
    /// A short label for the reason.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::PtsFieldSplit => "PTS field not wholly inside the packet",
            Self::MalformedHeader => "malformed header",
        }
    }
}

broadcast_core::impl_spec_display!(UnrewritableReason);

/// Something [`ForeignPtsRestamp`] did to a PID's timeline, for the host to log.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForeignPtsEvent {
    /// A PID's PTS was implausible and its offset (`PTS - PCR`) was learnt.
    #[non_exhaustive]
    Locked {
        /// The PID whose PES PTS are now rewritten.
        pid: Pid,
        /// `PTS - PCR` at the lock, in 90 kHz ticks (signed, within half a wrap).
        offset: i64,
    },
    /// A locked PID's offset was replaced.
    #[non_exhaustive]
    Relearned {
        /// The PID whose offset changed.
        pid: Pid,
        /// The offset before.
        old: i64,
        /// The offset after.
        new: i64,
        /// What forced the re-learn.
        reason: RelearnReason,
    },
    /// A locked PID's lock was dropped (a new PCR time base began).
    #[non_exhaustive]
    Released {
        /// The PID that is no longer rewritten.
        pid: Pid,
    },
    /// A PES start on a locked PID could not be rewritten and passed through.
    #[non_exhaustive]
    Unrewritable {
        /// The PID of the PES packet.
        pid: Pid,
        /// Why it could not be rewritten.
        reason: UnrewritableReason,
    },
}

/// A PES start on a locked PID whose PTS (and DTS, when present) must change.
///
/// Returned by [`ForeignPtsRestamp::observe`] and written into a buffer by
/// [`PtsRewrite::apply`]; the rewrite is a plain value so a shared packet is
/// only copied when it needs a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtsRewrite {
    pts_offset: usize,
    pts: [u8; MARKED_FIELD_LEN],
    dts: Option<(usize, [u8; MARKED_FIELD_LEN])>,
}

impl PtsRewrite {
    /// Byte offset of the `PTS` field within the 188-byte packet.
    #[must_use]
    pub const fn pts_offset(&self) -> usize {
        self.pts_offset
    }

    /// The replacement 5-byte `PTS` field, marker and prefix bits preserved.
    #[must_use]
    pub const fn pts_field(&self) -> &[u8; MARKED_FIELD_LEN] {
        &self.pts
    }

    /// Byte offset and replacement 5-byte field of the `DTS`, if one is present.
    #[must_use]
    pub const fn dts_field(&self) -> Option<(usize, &[u8; MARKED_FIELD_LEN])> {
        match self.dts {
            Some((offset, ref field)) => Some((offset, field)),
            None => None,
        }
    }

    /// Write the replacement timestamps into the packet at the recorded offsets.
    pub fn apply(&self, packet: &mut [u8; TS_PACKET_SIZE]) {
        packet[self.pts_offset..self.pts_offset + MARKED_FIELD_LEN].copy_from_slice(&self.pts);
        if let Some((offset, field)) = self.dts {
            packet[offset..offset + MARKED_FIELD_LEN].copy_from_slice(&field);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Anchor {
    packet: u64,
    pcr_27mhz: u64,
}

/// The last PCR rate measured on a PID: `(forward 27 MHz ticks, packets)`.
#[derive(Debug, Clone, Copy)]
struct Rate {
    forward_27mhz: u64,
    packets: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct PcrTrack {
    previous: Option<Anchor>,
    latest: Option<Anchor>,
    carried_rate: Option<Rate>,
}

impl PcrTrack {
    fn reset(&mut self) {
        self.carried_rate = self.carried_rate.or(self.rate());
        self.previous = None;
        self.latest = None;
    }

    fn rate(&self) -> Option<Rate> {
        let (first, last) = (self.previous?, self.latest?);
        let packets = last.packet.checked_sub(first.packet)?;
        (packets > 0).then(|| Rate {
            forward_27mhz: pcr_forward_distance(first.pcr_27mhz, last.pcr_27mhz),
            packets,
        })
    }

    fn observe(&mut self, packet: u64, pcr_27mhz: u64) {
        self.previous = self.latest;
        self.latest = Some(Anchor { packet, pcr_27mhz });
    }

    fn pcr_at(&self, packet: u64) -> Option<u64> {
        let last = self.latest?;
        let elapsed = u128::from(packet.checked_sub(last.packet)?);
        let rate = self.rate().or(self.carried_rate)?;
        let extrapolated = u128::from(rate.forward_27mhz) * elapsed / u128::from(rate.packets);
        let total = (u128::from(last.pcr_27mhz) + extrapolated) % u128::from(PCR_WRAP_27MHZ);
        Some(pcr_base_90k(total as u64))
    }
}

fn pcr_base_90k(pcr_27mhz: u64) -> u64 {
    (pcr_27mhz % PCR_WRAP_27MHZ) / broadcast_common::clock33::PCR_EXT_MODULUS
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    count: u32,
    deltas: [i64; MAX_PENDING_DELTAS],
}

impl Default for Pending {
    fn default() -> Self {
        Self {
            count: 0,
            deltas: [0; MAX_PENDING_DELTAS],
        }
    }
}

impl Pending {
    fn reset(&mut self) {
        self.count = 0;
    }

    fn push(&mut self, delta: i64) {
        let slot = usize::try_from(self.count)
            .unwrap_or(MAX_PENDING_DELTAS - 1)
            .min(MAX_PENDING_DELTAS - 1);
        self.deltas[slot] = delta;
        self.count = self.count.saturating_add(1);
    }

    fn len(&self) -> usize {
        usize::try_from(self.count)
            .unwrap_or(usize::MAX)
            .min(MAX_PENDING_DELTAS)
    }

    fn median(&self, take: usize, fallback: i64) -> i64 {
        let take = take.min(self.len());
        if take == 0 {
            return fallback;
        }
        let mut values = [0i64; MAX_PENDING_DELTAS];
        values[..take].copy_from_slice(&self.deltas[..take]);
        values[..take].sort_unstable();
        values[take / MEDIAN_DIVISOR]
    }
}

#[derive(Debug, Clone, Copy)]
struct Tracked {
    pcr_pid: Pid,
    lock: Option<i64>,
    pending: Pending,
}

#[derive(Debug, Clone)]
struct Program {
    pcr_pid: Pid,
    eligible: Vec<Pid>,
}

#[derive(Default)]
struct Tables {
    pat_reassembly: SectionReassembler,
    pmt_pids: Vec<Pid>,
    pmt_reassembly: BTreeMap<Pid, SectionReassembler>,
    programs: Vec<Program>,
}

#[derive(Debug, Clone, Copy)]
struct PcrRead {
    discontinuity: bool,
    pcr_27mhz: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
struct PesHeader {
    pts: Marked,
    pts_offset: usize,
    dts: Option<(usize, Marked)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PesHeaderError {
    Split,
    Malformed,
}

/// Foreign-clock PTS restamp: see the module docs.
///
/// # Example
///
/// ```rust
/// // `Pid` is re-exported by `ts_fix`'s dependency `mpeg_ts`; name it through
/// // the crate only if you already depend on `mpeg-ts`.
/// use ts_fix::{ForeignPtsBounds, ForeignPtsRestamp, TsFix};
///
/// let bounds = ForeignPtsBounds::new(180_000, 18_000, 9_000, 90_000, 3);
/// let mut restamp = ForeignPtsRestamp::new(bounds);
/// let mut packet = [0u8; 188];
///
/// // `observe` returns `Some` only for a PES start that must change:
/// if let Some(rewrite) = restamp.observe(&packet) {
///     rewrite.apply(&mut packet);
/// }
/// assert!(restamp.locks().is_empty());
///
/// // The same configuration as an engine operation:
/// let engine = TsFix::builder()
///     .restamp_foreign_pts(bounds)
///     .build()
///     .unwrap();
/// # let _ = engine;
/// ```
pub struct ForeignPtsRestamp {
    bounds: ForeignPtsBounds,
    tables: Tables,
    pcr: BTreeMap<Pid, PcrTrack>,
    tracked: BTreeMap<Pid, Tracked>,
    events: Vec<ForeignPtsEvent>,
    packets: u64,
}

impl ForeignPtsRestamp {
    /// Create a restamp with the caller's bounds.
    #[must_use]
    pub fn new(bounds: ForeignPtsBounds) -> Self {
        Self {
            bounds,
            tables: Tables::default(),
            pcr: BTreeMap::new(),
            tracked: BTreeMap::new(),
            events: Vec::new(),
            packets: 0,
        }
    }

    /// The caller's bounds.
    #[must_use]
    pub const fn bounds(&self) -> &ForeignPtsBounds {
        &self.bounds
    }

    /// Process one packet, editing the owned buffer in place:
    /// [`observe`](Self::observe) followed by [`PtsRewrite::apply`].
    pub fn process(&mut self, packet: &mut [u8; TS_PACKET_SIZE]) {
        if let Some(rewrite) = self.observe(packet) {
            rewrite.apply(packet);
        }
    }

    /// Process one shared, immutable packet.
    ///
    /// Learns from the packet (PAT, PMT, PCR, PES starts) and returns
    /// `Some(rewrite)` only when the packet must be written: a PES start on a
    /// locked PID whose PTS field lies wholly inside the packet.
    pub fn observe(&mut self, packet: &[u8; TS_PACKET_SIZE]) -> Option<PtsRewrite> {
        self.packets += 1;
        let pid = packet_pid(packet)?;
        if self.tables.pmt_pids.is_empty() && pid.value() != PAT_PID_VALUE {
            return None;
        }
        let header = TsHeader::parse(&packet[..TS_PACKET_HEADER_LEN]).ok()?;
        if pid.value() == PAT_PID_VALUE {
            if header.pusi {
                self.feed_pat(packet);
            }
            return None;
        }
        if self.tables.pmt_pids.contains(&pid) {
            if header.pusi {
                self.feed_pmt(pid, packet);
            }
            return None;
        }
        if self.is_program_pcr_pid(pid) {
            self.observe_pcr(packet, pid);
            return None;
        }
        let tracked = *self.tracked.get(&pid)?;
        if !header.pusi {
            return None;
        }
        self.observe_pes(packet, pid, tracked)
    }

    fn is_program_pcr_pid(&self, pid: Pid) -> bool {
        self.tables.programs.iter().any(|p| p.pcr_pid == pid)
    }

    fn feed_pat(&mut self, packet: &[u8; TS_PACKET_SIZE]) {
        let Some(start) = payload_start(packet) else {
            return;
        };
        let pusi = TsHeader::parse(&packet[..TS_PACKET_HEADER_LEN]).is_ok_and(|h| h.pusi);
        self.tables.pat_reassembly.feed(&packet[start..], pusi);
        while let Some(section) = self.tables.pat_reassembly.pop_section() {
            let Ok(pat) = PatSection::parse(&section) else {
                continue;
            };
            if !pat.current_next_indicator {
                continue;
            }
            for entry in &pat.entries {
                if entry.program_number != 0 && !self.tables.pmt_pids.contains(&entry.pid) {
                    self.tables.pmt_pids.push(entry.pid);
                }
            }
        }
    }

    fn feed_pmt(&mut self, pid: Pid, packet: &[u8; TS_PACKET_SIZE]) {
        let Some(start) = payload_start(packet) else {
            return;
        };
        let pusi = TsHeader::parse(&packet[..TS_PACKET_HEADER_LEN]).is_ok_and(|h| h.pusi);
        let reassembly = self.tables.pmt_reassembly.entry(pid).or_default();
        reassembly.feed(&packet[start..], pusi);
        let mut sections = Vec::new();
        while let Some(section) = reassembly.pop_section() {
            sections.push(section);
        }
        for section in sections {
            let Ok(pmt) = PmtSection::parse(&section) else {
                continue;
            };
            if pmt.current_next_indicator {
                self.install_pmt(&pmt);
            }
        }
    }

    fn install_pmt(&mut self, pmt: &PmtSection<'_>) {
        let pcr_pid = pmt.pcr_pid;
        let mut eligible = Vec::new();
        for stream in &pmt.streams {
            if is_eligible(stream.stream_type, &stream.es_info) {
                eligible.push(stream.elementary_pid);
            }
        }
        let replaced: Vec<Pid> = self
            .tables
            .programs
            .iter()
            .filter(|p| p.pcr_pid == pcr_pid)
            .flat_map(|p| p.eligible.iter().copied())
            .collect();
        for old in replaced {
            if !eligible.contains(&old) {
                self.tracked.remove(&old);
                self.events.push(ForeignPtsEvent::Released { pid: old });
            }
        }
        let program = Program {
            pcr_pid,
            eligible: eligible.clone(),
        };
        match self
            .tables
            .programs
            .iter_mut()
            .find(|p| p.pcr_pid == pcr_pid)
        {
            Some(existing) => *existing = program,
            None => self.tables.programs.push(program),
        }
        for stream_pid in eligible {
            self.tracked.entry(stream_pid).or_insert(Tracked {
                pcr_pid,
                lock: None,
                pending: Pending::default(),
            });
        }
    }

    fn observe_pcr(&mut self, packet: &[u8; TS_PACKET_SIZE], pid: Pid) {
        let Some(read) = read_pcr(packet) else {
            return;
        };
        if read.discontinuity {
            self.release_locks(pid);
            if let Some(track) = self.pcr.get_mut(&pid) {
                track.reset();
            }
        }
        let Some(pcr) = read.pcr_27mhz else {
            return;
        };
        if !read.discontinuity {
            let track = self.pcr.get(&pid).copied().unwrap_or_default();
            if let Some(last) = track.latest {
                let step = pcr_signed_distance(last.pcr_27mhz, pcr);
                let limit = self
                    .bounds
                    .pcr_jump
                    .saturating_mul(broadcast_common::clock33::PCR_EXT_MODULUS);
                if step < 0 || (step as u64) > limit {
                    self.release_locks(pid);
                    if let Some(track) = self.pcr.get_mut(&pid) {
                        track.reset();
                    }
                }
            }
        }
        self.pcr.entry(pid).or_default().observe(self.packets, pcr);
    }

    fn release_locks(&mut self, pcr_pid: Pid) {
        let mut released = Vec::new();
        for (pid, tracked) in self.tracked.iter_mut() {
            if tracked.pcr_pid == pcr_pid && tracked.lock.take().is_some() {
                tracked.pending.reset();
                released.push(*pid);
            }
        }
        for pid in released {
            self.events.push(ForeignPtsEvent::Released { pid });
        }
    }

    fn observe_pes(
        &mut self,
        packet: &[u8; TS_PACKET_SIZE],
        pid: Pid,
        tracked: Tracked,
    ) -> Option<PtsRewrite> {
        let start = payload_start(packet)?;
        let header = match parse_pes_header(packet, start) {
            Ok(Some(header)) => header,
            Ok(None) => return None,
            Err(error) => {
                if tracked.lock.is_some() {
                    let reason = match error {
                        PesHeaderError::Split => UnrewritableReason::PtsFieldSplit,
                        PesHeaderError::Malformed => UnrewritableReason::MalformedHeader,
                    };
                    self.events
                        .push(ForeignPtsEvent::Unrewritable { pid, reason });
                }
                return None;
            }
        };
        let pcr = self.pcr.get(&tracked.pcr_pid)?.pcr_at(self.packets)?;
        let delta = signed_distance(pcr, header.pts.timestamp);
        let offset = match tracked.lock {
            None if delta.abs() <= self.bounds.plausibility => return None,
            None => {
                let offset = delta;
                self.set_lock(pid, Some(offset));
                self.events.push(ForeignPtsEvent::Locked { pid, offset });
                offset
            }
            Some(offset) => {
                let rewritten = add_signed(header.pts.timestamp, shift(offset, self.bounds.lead));
                let target = add_signed(pcr, self.bounds.lead);
                if signed_distance(target, rewritten).abs() <= self.bounds.drift {
                    if let Some(tracked) = self.tracked.get_mut(&pid) {
                        tracked.pending.reset();
                    }
                    offset
                } else {
                    let needed = self.bounds.relearn_after.max(1);
                    let confirmed = self.pending_out_of_drift(pid, delta, needed);
                    if confirmed {
                        let new = self.take_median(pid, delta, needed);
                        self.set_lock(pid, Some(new));
                        self.events.push(ForeignPtsEvent::Relearned {
                            pid,
                            old: offset,
                            new,
                            reason: RelearnReason::Drift,
                        });
                        new
                    } else {
                        offset
                    }
                }
            }
        };
        let delta = shift(offset, self.bounds.lead);
        let pts = reencode(add_signed(header.pts.timestamp, delta), header.pts);
        let dts = header
            .dts
            .map(|(at, dts)| (at, reencode(add_signed(dts.timestamp, delta), dts)));
        Some(PtsRewrite {
            pts_offset: header.pts_offset,
            pts,
            dts,
        })
    }

    fn set_lock(&mut self, pid: Pid, lock: Option<i64>) {
        if let Some(tracked) = self.tracked.get_mut(&pid) {
            tracked.lock = lock;
            tracked.pending.reset();
        }
    }

    /// Record one out-of-drift delta; true when `relearn_after` consecutive
    /// ones (including this) confirm a new offset.
    fn pending_out_of_drift(&mut self, pid: Pid, delta: i64, needed: u32) -> bool {
        let Some(tracked) = self.tracked.get_mut(&pid) else {
            return false;
        };
        tracked.pending.push(delta);
        tracked.pending.count >= needed
    }

    fn take_median(&mut self, pid: Pid, current_delta: i64, needed: u32) -> i64 {
        let take = usize::try_from(needed).unwrap_or(MAX_PENDING_DELTAS);
        match self.tracked.get_mut(&pid) {
            Some(tracked) => tracked
                .pending
                .median(take.min(tracked.pending.len()), current_delta),
            None => current_delta,
        }
    }

    /// Drain the events accumulated so far.
    pub fn take_events(&mut self) -> Vec<ForeignPtsEvent> {
        core::mem::take(&mut self.events)
    }

    /// Whether `pid` is locked (its PES PTS are being rewritten).
    #[must_use]
    pub fn is_locked(&self, pid: Pid) -> bool {
        self.tracked.get(&pid).is_some_and(|t| t.lock.is_some())
    }

    /// Every locked PID with its current offset.
    pub fn locks(&self) -> Vec<(Pid, i64)> {
        self.tracked
            .iter()
            .filter_map(|(pid, t)| t.lock.map(|offset| (*pid, offset)))
            .collect()
    }
}

fn shift(offset: i64, lead: i64) -> i64 {
    lead.saturating_sub(offset)
}

fn reencode(timestamp: u64, marked: Marked) -> [u8; MARKED_FIELD_LEN] {
    pack_marked_with(timestamp, marked.prefix, marked.markers)
}

fn packet_pid(packet: &[u8; TS_PACKET_SIZE]) -> Option<Pid> {
    let high = packet.get(1)?;
    let low = packet.get(TS_PID_LOW_OFFSET)?;
    Some(Pid::from_wire_masked(
        (u16::from(high & TS_PID_HIGH_MASK) << TS_PID_HIGH_SHIFT) | u16::from(*low),
    ))
}

fn payload_start(packet: &[u8]) -> Option<usize> {
    let header = TsHeader::parse(packet.get(..TS_PACKET_HEADER_LEN)?).ok()?;
    if !header.has_payload() {
        return None;
    }
    let mut cursor = TS_PAYLOAD_START;
    if header.has_adaptation() {
        cursor += 1 + usize::from(*packet.get(TS_PAYLOAD_START)?);
    }
    (cursor < TS_PACKET_SIZE).then_some(cursor)
}

fn read_pcr(packet: &[u8]) -> Option<PcrRead> {
    let parsed = mpeg_ts::ts::TsPacket::parse(packet).ok()?;
    let field = parsed.adaptation_field()?.ok()?;
    let discontinuity = field.discontinuity_indicator;
    let pcr_27mhz = field.pcr.map(|pcr| pcr.as_27mhz());
    Some(PcrRead {
        discontinuity,
        pcr_27mhz,
    })
}

fn parse_pes_header(
    packet: &[u8],
    payload_start: usize,
) -> Result<Option<PesHeader>, PesHeaderError> {
    let payload = packet
        .get(payload_start..TS_PACKET_SIZE)
        .ok_or(PesHeaderError::Malformed)?;
    if payload.first_chunk::<{ PES_START_CODE_PREFIX.len() }>() != Some(&PES_START_CODE_PREFIX) {
        return Ok(None);
    }
    if payload.len() < PES_FLAGS_OFFSET + 1 {
        return Err(PesHeaderError::Split);
    }
    let flags = payload[PES_FLAGS_OFFSET];
    let kind = flags & PES_PTS_DTS_FLAGS_MASK;
    if kind != PES_PTS_DTS_FLAGS_PTS_ONLY && kind != PES_PTS_DTS_FLAGS_PTS_DTS {
        return Ok(None);
    }
    if payload.len() < PES_HEADER_LENGTH_OFFSET + 1 {
        return Err(PesHeaderError::Split);
    }
    let header_len = usize::from(payload[PES_HEADER_LENGTH_OFFSET]);
    let with_dts = kind == PES_PTS_DTS_FLAGS_PTS_DTS;
    let needed = if with_dts {
        PES_PTS_DTS_PAIR_LEN
    } else {
        PES_PTS_DTS_LEN
    };
    if header_len < needed {
        return Err(PesHeaderError::Malformed);
    }
    let pts_offset = payload_start + PES_OPTIONAL_HEADER_START;
    let dts_offset = pts_offset + PES_PTS_DTS_LEN;
    let end = if with_dts {
        dts_offset + PES_PTS_DTS_LEN
    } else {
        pts_offset + PES_PTS_DTS_LEN
    };
    if end > TS_PACKET_SIZE {
        return Err(PesHeaderError::Split);
    }
    let pts = read_marked(packet, pts_offset)?;
    let dts = if with_dts {
        Some((dts_offset, read_marked(packet, dts_offset)?))
    } else {
        None
    };
    Ok(Some(PesHeader {
        pts,
        pts_offset,
        dts,
    }))
}

fn read_marked(packet: &[u8], offset: usize) -> Result<Marked, PesHeaderError> {
    let field: [u8; MARKED_FIELD_LEN] = packet
        .get(offset..offset + MARKED_FIELD_LEN)
        .and_then(|s| s.try_into().ok())
        .ok_or(PesHeaderError::Split)?;
    Ok(unpack_marked(&field))
}

fn is_eligible(stream_type: StreamType, es_info: &dvb_si::descriptors::DescriptorLoop<'_>) -> bool {
    if stream_type.to_u8() == TIMED_TEXT_STREAM_TYPE {
        return true;
    }
    stream_type == StreamType::PesPrivateData
        && mpeg_ts::descriptor_loop::RawDescriptorLoop::new(es_info.raw())
            .entries()
            .filter_map(Result::ok)
            .any(|entry| {
                matches!(
                    entry.tag,
                    SUBTITLING_DESCRIPTOR_TAG
                        | TELETEXT_DESCRIPTOR_TAG
                        | VBI_DATA_DESCRIPTOR_TAG
                        | VBI_TELETEXT_DESCRIPTOR_TAG
                )
            })
}

/// The builder operation: delegates every packet to [`ForeignPtsRestamp`].
pub(crate) struct ForeignPtsOp {
    restamp: ForeignPtsRestamp,
}

impl ForeignPtsOp {
    pub(crate) fn new(bounds: ForeignPtsBounds) -> Self {
        Self {
            restamp: ForeignPtsRestamp::new(bounds),
        }
    }
}

impl crate::ops::Op for ForeignPtsOp {
    fn process(
        &mut self,
        packet: &[u8],
        _model: &mut crate::ops::StreamModel,
        out: &mut dyn FnMut(&[u8]),
    ) {
        if packet.len() != TS_PACKET_SIZE {
            out(packet);
            return;
        }
        let mut buf = [0u8; TS_PACKET_SIZE];
        buf.copy_from_slice(packet);
        self.restamp.process(&mut buf);
        out(&buf);
    }

    fn flush(&mut self, _model: &mut crate::ops::StreamModel, _out: &mut dyn FnMut(&[u8])) {}
}
