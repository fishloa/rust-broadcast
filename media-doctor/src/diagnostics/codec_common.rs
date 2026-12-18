//! Shared helpers for the v2 codec-level checks (issue #567).
//!
//! Each codec check needs the PMT-declared `stream_type` (ISO/IEC 13818-1
//! Table 2-34) for every elementary stream PID, plus per-PID access-unit
//! reassembly. This module factors out the bits every check in
//! `codec_signalling`/`param_sets`/`interlace` would otherwise duplicate:
//! PAT/PMT discovery (typed via `dvb-si`) and PES→access-unit reassembly (via
//! `mpeg-pes`), reusing `mpeg-ts`'s `SectionReassembler` the same way
//! `PatPmtVersionCheck` does.
//!
//! No NAL/SPS parsing lives here — that stays below in `broadcast-bitstream`
//! (`broadcast_bitstream::nal`, `broadcast_bitstream::annexb`) and `transmux`
//! (`broadcast_bitstream::sps::decode_avc_sps`, `broadcast_bitstream::sps::decode_hevc_sps`); this module only locates the elementary
//! streams, their PMT-declared type, and hands each check the PES-stripped
//! elementary-stream bytes for a completed access unit.

use alloc::collections::btree_map::BTreeMap;
use alloc::vec::Vec;
use mpeg_ts::pid::Pid;

use broadcast_core::Parse;
use broadcast_core::damage::Damage;
use dvb_si::tables::pat::{self, PatSection};
use dvb_si::tables::pmt::{PmtSection, StreamType};
use mpeg_pes::PesAssembler;
use mpeg_ts::section::Section;
use mpeg_ts::ts::{ScramblingControl, SectionReassembler, TsPacket};
use mpeg_ts::unit::Continuity;

use crate::report::{Finding, Location, Report, Severity};

/// Rule id of a finding that reports a PES unit `PesAssembler` dropped.
const PES_DAMAGE_RULE: &str = "pes-damage";

/// Report one PES-assembly loss (a continuity gap, a short bounded unit,
/// trailing bytes or the unit cap) as a finding at `packet_index` on `pid`,
/// the same way the checks report what they saw on this PID.
pub(crate) fn report_pes_damage(
    report: &mut Report,
    packet_index: usize,
    pid: Pid,
    damage: &Damage,
) {
    let bytes = damage.location().count().unwrap_or(0);
    report.push(Finding::new(
        Severity::Warning,
        Location::at_pid(packet_index, pid),
        PES_DAMAGE_RULE,
        alloc::format!(
            "PES reassembly dropped {bytes} bytes on PID 0x{:04X}: {} (ISO/IEC 13818-1 §2.4.3.3, §2.4.3.6)",
            pid.value(),
            damage.what(),
        ),
    ));
}

/// The packet's `continuity_counter` and adaptation-field
/// `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.3), for `PesAssembler`.
pub(crate) fn packet_continuity(pkt: &TsPacket<'_>) -> Continuity {
    let discontinuity = pkt
        .adaptation_field()
        .and_then(Result::ok)
        .is_some_and(|af| af.discontinuity_indicator);
    Continuity::new(pkt.header.continuity_counter, discontinuity)
}

/// A PAT section that passed every gate: typed-parseable, CRC-valid, current
/// (not a next-generation section), and not from a reserved PID.
///
/// Used **both** for version tracking and for PMT-PID discovery, so a
/// corrupt or stale PAT can never register a PMT PID (audit MD-W1(a)/(c)).
pub(crate) fn current_pat(raw: &[u8]) -> Option<PatSection> {
    let pat = PatSection::parse(raw).ok()?;
    // The typed parse does not cover the CRC — validate it explicitly
    // (ISO/IEC 13818-1 Annex B).
    Section::parse(raw).ok()?.validate_crc().ok()?;
    // A next-generation section is not the current one (ISO/IEC 13818-1
    // §2.4.4.11).
    pat.current_next_indicator.then_some(pat)
}

/// The PMT PIDs a current PAT declares, ignoring the NIT entry
/// (`program_number == 0`, ISO/IEC 13818-1 §2.4.4.4) and any reserved PID.
///
/// A PAT entry naming PID 0 would otherwise collide with the PAT PID itself;
/// PID 0x1FFF (`NULL`) is reserved and can never carry a PMT
/// (§2.4.3.3).
pub(crate) fn declared_pmt_pids(pat: &PatSection) -> impl Iterator<Item = Pid> + '_ {
    pat.entries.iter().filter_map(|entry| {
        let pid = entry.pid;
        (entry.program_number != pat::PROGRAM_NUMBER_NIT
            && pid != pat::PID
            && pid != mpeg_ts::pid::well_known::NULL)
            .then_some(pid)
    })
}

/// A PMT section that passed the same gates as [`current_pat`]: typed-parseable,
/// CRC-valid (ISO/IEC 13818-1 Annex B) and current (`current_next_indicator`
/// set, §2.4.4.11).
pub(crate) fn current_pmt(raw: &[u8]) -> Option<PmtSection<'_>> {
    let pmt = PmtSection::parse(raw).ok()?;
    Section::parse(raw).ok()?.validate_crc().ok()?;
    pmt.current_next_indicator.then_some(pmt)
}

/// One elementary stream declared by a program's PMT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclaredStream {
    /// Elementary stream PID.
    pub pid: Pid,
    /// PMT-declared `stream_type` (ISO/IEC 13818-1 Table 2-34).
    pub stream_type: StreamType,
}

/// Every elementary stream a transport stream's PMT layer declares, one entry
/// per PID, in PID order.
///
/// Built by [`PmtStreamCollector`], fed one packet at a time (or in one step by
/// [`PmtStreamIndex::from_ts`]), so a multi-gigabyte capture never has to be
/// held whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PmtStreamIndex {
    streams: Vec<DeclaredStream>,
}

impl PmtStreamIndex {
    /// An index that declares nothing.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Walk `ts` following PAT → every PMT, returning every elementary
    /// stream declared, one entry per PID.
    ///
    /// A PMT repeats on the air (typically about every 100 ms — ISO/IEC
    /// 13818-1 §2.4.4.2's PSI repetition-rate advice), so a stream's PID list
    /// is walked far more than once end to end; without deduping, both the
    /// collector's own `Vec` and every caller's `.contains()` scan over it
    /// grow linearly with repetitions rather than with the number of actually
    /// declared PIDs — quadratic overall (issue #1069 / audit MD-C2). Dedup by
    /// elementary PID, keeping the latest PMT generation seen for that PID (a
    /// version bump legitimately changes a PID's declared `stream_type`, and
    /// the most recent one is authoritative); returned in PID order.
    ///
    /// Malformed/unparseable, CRC-failing or next-generation
    /// (`current_next_indicator == 0`) PAT or PMT sections are skipped rather
    /// than propagated — a codec check degrades to "nothing declared" on a
    /// broken PSI layer instead of panicking; other diagnostics (e.g.
    /// `PatPmtVersionCheck`) already cover PSI-layer faults.
    #[must_use]
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_ts(ts: &[u8]) -> Self {
        let mut collector = PmtStreamCollector::new();
        for packet in ts.chunks_exact(mpeg_ts::ts::TS_PACKET_SIZE) {
            collector.feed(packet);
        }
        collector.finish()
    }

    /// The declared streams, in PID order.
    #[must_use]
    pub fn streams(&self) -> &[DeclaredStream] {
        &self.streams
    }

    /// Whether the PMT layer declared no elementary stream at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }
}

/// Streaming PAT → PMT discovery behind [`PmtStreamIndex`].
///
/// Feed one 188-byte TS packet at a time in wire order; call
/// [`finish`](Self::finish) at end of stream for the index the rest of the
/// pass is judged against.
pub struct PmtStreamCollector {
    reassemblers: BTreeMap<Pid, SectionReassembler>,
    pmt_pids: Vec<Pid>,
    declared: BTreeMap<Pid, StreamType>,
}

impl PmtStreamCollector {
    /// A collector that has seen no packet yet.
    #[must_use]
    pub fn new() -> Self {
        let mut reassemblers: BTreeMap<Pid, SectionReassembler> = BTreeMap::new();
        reassemblers.entry(dvb_si::tables::pat::PID).or_default();
        Self {
            reassemblers,
            pmt_pids: Vec::new(),
            declared: BTreeMap::new(),
        }
    }

    /// Feed one TS packet.
    pub fn feed(&mut self, packet: &[u8]) {
        let Ok(pkt) = TsPacket::parse(packet) else {
            return;
        };
        let pid = pkt.header.pid;
        let Some(payload) = pkt.payload else {
            return;
        };
        let pusi = pkt.header.pusi;
        let Some(reassembler) = self.reassemblers.get_mut(&pid) else {
            return;
        };
        reassembler.feed(payload, pusi);

        let mut new_pmt_pids: Vec<Pid> = Vec::new();
        while let Some(section) = self
            .reassemblers
            .get_mut(&pid)
            .and_then(SectionReassembler::pop_section)
        {
            if pid == dvb_si::tables::pat::PID {
                if let Some(pat) = current_pat(&section) {
                    for pmt_pid in declared_pmt_pids(&pat) {
                        if !self.pmt_pids.contains(&pmt_pid) && !new_pmt_pids.contains(&pmt_pid) {
                            new_pmt_pids.push(pmt_pid);
                        }
                    }
                }
            } else if let Some(pmt) = current_pmt(&section) {
                for stream in &pmt.streams {
                    self.declared
                        .insert(stream.elementary_pid, stream.stream_type);
                }
            }
        }
        for pmt_pid in new_pmt_pids {
            self.pmt_pids.push(pmt_pid);
            self.reassemblers.entry(pmt_pid).or_default();
        }
    }

    /// The index this collector's whole pass declared.
    #[must_use]
    pub fn finish(self) -> PmtStreamIndex {
        PmtStreamIndex {
            streams: self
                .declared
                .into_iter()
                .map(|(pid, stream_type)| DeclaredStream { pid, stream_type })
                .collect(),
        }
    }
}

impl Default for PmtStreamCollector {
    fn default() -> Self {
        Self::new()
    }
}

/// The batch form of [`PmtStreamIndex::from_ts`], for the tests that judge a
/// whole buffer.
#[cfg(test)]
pub(crate) fn collect_pmt_streams(ts: &[u8]) -> Vec<DeclaredStream> {
    PmtStreamIndex::from_ts(ts).streams
}

/// Scan `payload` for a byte offset at which a well-formed ADTS header parses
/// (ISO/IEC 13818-7 §6.2, via [`broadcast_bitstream::parse_adts_header`]) — not assumed
/// to sit at offset 0, so this tolerates leading PES stuffing.
///
/// Shared by every check that asks whether an AAC stream is really
/// ADTS-framed (`CodecSignallingCheck`, `media-doctor watch`); it lived as two
/// identical copies before (audit MD-W10).
pub(crate) fn has_adts_sync(payload: &[u8]) -> bool {
    (0..payload.len()).any(|off| broadcast_bitstream::parse_adts_header(&payload[off..]).is_ok())
}

/// Elementary-stream PIDs among `streams` matching `stream_type`, in PMT wire
/// order.
pub(crate) fn pids_with_stream_type(
    streams: &[DeclaredStream],
    stream_type: StreamType,
) -> Vec<Pid> {
    streams
        .iter()
        .filter(|s| s.stream_type == stream_type)
        .map(|s| s.pid)
        .collect()
}

/// Reassemble PES access units on every PID accepted by the caller's predicate,
/// one TS packet at a time.
///
/// Each completed unit is handed to `on_payload` as the PES-header-stripped
/// elementary-stream bytes (ISO/IEC 13818-1 §2.4.3.6), the 0-based index of the
/// TS packet that completed it, and the PID it came from.
///
/// Any PID left with a partially-assembled unit at end of stream is flushed by
/// [`finish`](Self::finish), attributed to the last packet index — mirrors
/// `PtsCheck`'s flush step.
#[derive(Default)]
pub struct AccessUnitScanner {
    assemblers: BTreeMap<Pid, PesAssembler>,
    index: usize,
}

impl AccessUnitScanner {
    /// A scanner that has seen no packet yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of packets fed so far (the 0-based index of the next one).
    #[must_use]
    pub fn packets_seen(&self) -> usize {
        self.index
    }

    /// Feed one TS packet. Every loss the PES assembler takes on the packet
    /// (a continuity gap that discarded the unit in progress, a bounded unit
    /// short of its `PES_packet_length`, trailing bytes past a finished unit,
    /// or the unit cap) is returned for the caller to report.
    pub fn feed(
        &mut self,
        packet: &[u8],
        wanted: &mut impl FnMut(Pid) -> bool,
        on_payload: &mut impl FnMut(&[u8], usize, Pid),
    ) -> Vec<(Pid, Damage)> {
        let index = self.index;
        self.index += 1;
        let mut damages = Vec::new();
        let Ok(pkt) = TsPacket::parse(packet) else {
            return damages;
        };
        let pid = pkt.header.pid;
        if !wanted(pid) {
            return damages;
        }
        if pkt.header.scrambling != ScramblingControl::NotScrambled {
            return damages;
        }
        let Some(payload) = pkt.payload else {
            return damages;
        };
        if payload.is_empty() {
            return damages;
        }
        let pusi = pkt.header.pusi;
        let continuity = Some(packet_continuity(&pkt));
        let assembler = self
            .assemblers
            .entry(pid)
            .or_insert_with(|| PesAssembler::new(crate::PES_UNIT_BYTES));
        assembler.feed(pusi, payload, continuity);
        while let Some(pes_bytes) = assembler.pop() {
            if let Ok(pes) = mpeg_pes::PesPacket::parse(&pes_bytes) {
                on_payload(pes.payload, index, pid);
            }
        }
        damages.extend(
            assembler
                .take_damage()
                .into_iter()
                .map(|damage| (pid, damage)),
        );
        damages
    }

    /// Flush every partially-assembled unit, attributed to the last packet fed.
    pub fn finish(&mut self, on_payload: &mut impl FnMut(&[u8], usize, Pid)) -> Vec<(Pid, Damage)> {
        let mut damages = Vec::new();
        let last = self.index.saturating_sub(1);
        for (&pid, assembler) in self.assemblers.iter_mut() {
            if let Some(pes_bytes) = assembler.flush()
                && let Ok(pes) = mpeg_pes::PesPacket::parse(&pes_bytes)
            {
                on_payload(pes.payload, last, pid);
            }
            damages.extend(
                assembler
                    .take_damage()
                    .into_iter()
                    .map(|damage| (pid, damage)),
            );
        }
        damages
    }
}

/// Test-only helpers shared by every codec-check test module: build a minimal
/// but real (typed, CRC-correct) PAT + PMT TS declaring a set of elementary
/// streams, via `dvb-si`'s own section builders + `mpeg-ts`'s
/// `SectionPacketiser` — never hand-rolled bytes.
#[cfg(test)]
pub(crate) mod tests {
    use super::collect_pmt_streams;
    use alloc::vec::Vec;

    use broadcast_core::Serialize;
    use dvb_si::descriptors::any::DescriptorLoop;
    use dvb_si::tables::pat::{PatEntry, PatSection};
    use dvb_si::tables::pmt::{PmtSection, PmtStream, StreamType};
    use mpeg_ts::mux::SectionPacketiser;
    use mpeg_ts::pid::Pid;
    use mpeg_ts::ts::TS_PACKET_SIZE;

    /// PMT PID used by every test fixture built here.
    pub(crate) const TEST_PMT_PID: Pid = Pid::from_const(0x0100);

    fn serialize_section<S: Serialize>(section: &S) -> Vec<u8>
    where
        S::Error: core::fmt::Debug,
    {
        let mut buf = alloc::vec![0u8; section.serialized_len()];
        let n = section.serialize_into(&mut buf).expect("serialize section");
        buf.truncate(n);
        buf
    }

    /// Build a single-program TS with only a PAT + PMT declaring the given
    /// `(elementary_pid, stream_type)` pairs — no elementary stream data at
    /// all. Used to test the "PMT declares a stream that never decodes"
    /// signalling-mismatch path.
    pub(crate) fn build_pat_pmt_ts(streams: &[(u16, StreamType)]) -> Vec<u8> {
        build_pat_pmt_ts_versioned(streams, 0, true)
    }

    /// As [`build_pat_pmt_ts`], with an explicit `version_number` and
    /// `current_next_indicator`, so version-change tests can build a real
    /// second generation (or an ISO/IEC 13818-1 §2.4.4.11 next-generation
    /// section) through `dvb-si`'s own builders rather than hand-rolled bytes.
    pub(crate) fn build_pat_pmt_ts_versioned(
        streams: &[(u16, StreamType)],
        version_number: u8,
        current_next_indicator: bool,
    ) -> Vec<u8> {
        let pat = PatSection::new(
            1,
            version_number,
            current_next_indicator,
            0,
            0,
            alloc::vec![PatEntry::new(1, TEST_PMT_PID)],
        );
        let pmt_streams: Vec<PmtStream<'_>> = streams
            .iter()
            .map(|&(pid, stream_type)| {
                PmtStream::new(
                    stream_type,
                    Pid::from_wire_masked(pid),
                    DescriptorLoop::new(&[]),
                )
            })
            .collect();
        let pcr_pid = streams.first().map(|&(pid, _)| pid).unwrap_or(0x1FFF);
        let pmt = PmtSection::new(
            1,
            dvb_si::tables::SectionVersion::new(version_number, current_next_indicator, 0, 0),
            Pid::try_new(pcr_pid).expect("pid fits the 13-bit field"),
            DescriptorLoop::new(&[]),
            pmt_streams,
        );

        let pat_bytes = serialize_section(&pat);
        let pmt_bytes = serialize_section(&pmt);

        let mut ts = Vec::new();
        for pkt in SectionPacketiser::new(dvb_si::tables::pat::PID).packetise(&[&pat_bytes]) {
            ts.extend_from_slice(&pkt);
        }
        for pkt in SectionPacketiser::new(TEST_PMT_PID).packetise(&[&pmt_bytes]) {
            ts.extend_from_slice(&pkt);
        }
        assert_eq!(ts.len() % TS_PACKET_SIZE, 0);
        ts
    }

    /// A PAT declaring several programs whose PMTs share one PSI PID (legal —
    /// ISO/IEC 13818-1 §2.4.4.9; the sub-tables are distinguished by
    /// `table_id_extension`), each PMT carrying one elementary stream
    /// `(program_number, elementary_pid, stream_type, version_number)`.
    pub(crate) fn build_shared_pid_pmt_ts(programs: &[(u16, u16, StreamType, u8)]) -> Vec<u8> {
        let pat = PatSection::new(
            1,
            0,
            true,
            0,
            0,
            programs
                .iter()
                .map(|&(program_number, _, _, _)| PatEntry::new(program_number, TEST_PMT_PID))
                .collect(),
        );
        let pat_bytes = serialize_section(&pat);

        let mut ts = Vec::new();
        for pkt in SectionPacketiser::new(dvb_si::tables::pat::PID).packetise(&[&pat_bytes]) {
            ts.extend_from_slice(&pkt);
        }
        for &(program_number, elementary_pid, stream_type, version_number) in programs {
            let pmt = PmtSection::new(
                program_number,
                dvb_si::tables::SectionVersion::new(version_number, true, 0, 0),
                Pid::try_new(elementary_pid).expect("pid fits the 13-bit field"),
                DescriptorLoop::new(&[]),
                alloc::vec![PmtStream::new(
                    stream_type,
                    Pid::try_new(elementary_pid).expect("pid fits the 13-bit field"),
                    DescriptorLoop::new(&[])
                )],
            );
            let pmt_bytes = serialize_section(&pmt);
            for pkt in SectionPacketiser::new(TEST_PMT_PID).packetise(&[&pmt_bytes]) {
                ts.extend_from_slice(&pkt);
            }
        }
        assert_eq!(ts.len() % TS_PACKET_SIZE, 0);
        ts
    }

    /// Wrap `payload` in a minimal PES header (no PTS/DTS, `stream_id`
    /// caller-chosen) — ISO/IEC 13818-1 §2.4.3.6/§2.4.3.7 optional-header-less
    /// form (`PTS_DTS_flags = 00`).
    pub(crate) fn build_pes(stream_id: u8, payload: &[u8]) -> Vec<u8> {
        let pes_len = 3 + payload.len();
        let mut pes = alloc::vec![0x00, 0x00, 0x01, stream_id];
        pes.extend_from_slice(&(pes_len as u16).to_be_bytes());
        pes.push(0x80); // flags1: marker + no special flags
        pes.push(0x00); // flags2: PTS_DTS_flags = 00
        pes.push(0x00); // PES_header_data_length = 0
        pes.extend_from_slice(payload);
        pes
    }

    /// Wrap PES bytes in a single 188-byte TS packet — the same pattern
    /// `pts_check`'s tests use: any bytes of `pes_bytes` past the 184-byte
    /// payload capacity are silently dropped (fine for these tests since every
    /// crafted PES here fits in one packet). A PES shorter than the packet
    /// payload is padded in the adaptation field (ISO/IEC 13818-1 §2.4.3.4:
    /// PES over TS stuffs the adaptation field, never the payload), so the
    /// payload ends exactly at the PES's stated length.
    pub(crate) fn make_pes_packet(pid: Pid, cc: u8, pes_bytes: &[u8]) -> Vec<u8> {
        let mut pkt = alloc::vec![0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = 0x40 | (((pid.value() >> 8) as u8) & 0x1F); // PUSI=1
        pkt[2] = (pid.value() & 0xFF) as u8;
        let len = pes_bytes.len().min(TS_PACKET_SIZE - 4);
        if len == TS_PACKET_SIZE - 4 {
            pkt[3] = 0x10 | (cc & 0x0F); // AFC=01 (payload only)
            pkt[4..4 + len].copy_from_slice(&pes_bytes[..len]);
            return pkt;
        }
        // 4-byte header + adaptation_field_length byte + adaptation field +
        // payload = 188: the adaptation field (length byte + stuffing) fills
        // the rest after `len` payload bytes.
        let af_len = (TS_PACKET_SIZE - 4 - 1 - len) as u8;
        pkt[3] = 0x30 | (cc & 0x0F); // AFC=11 (adaptation + payload)
        pkt[4] = af_len;
        if af_len > 0 {
            pkt[5] = 0x00; // flags: no fields
        }
        let start = TS_PACKET_SIZE - len;
        pkt[start..start + len].copy_from_slice(&pes_bytes[..len]);
        pkt
    }

    /// A single real PMT section, on `pid`, for program 1 declaring one H.264
    /// elementary stream — used to plant a PMT on a PID a PAT does *not*
    /// declare (a corrupted/aliased multiplex) without involving the PAT.
    pub(crate) fn build_pmt_ts_on_pid(pid: Pid, version_number: u8) -> Vec<u8> {
        let pmt = PmtSection::new(
            1,
            dvb_si::tables::SectionVersion::new(version_number, true, 0, 0),
            ELEMENTARY_PID,
            DescriptorLoop::new(&[]),
            alloc::vec![PmtStream::new(
                StreamType::H264,
                ELEMENTARY_PID,
                DescriptorLoop::new(&[])
            )],
        );
        let pmt_bytes = serialize_section(&pmt);
        let mut ts = Vec::new();
        for pkt in SectionPacketiser::new(pid).packetise(&[&pmt_bytes]) {
            ts.extend_from_slice(&pkt);
        }
        ts
    }

    /// Elementary-stream PID used by every test fixture built here.
    pub(crate) const ELEMENTARY_PID: Pid = Pid::from_const(0x0101);

    pub(crate) fn pmt_packet_range(ts: &[u8]) -> core::ops::Range<usize> {
        for i in 0..ts.len() / TS_PACKET_SIZE {
            let p = &ts[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE];
            let pid = (u16::from(p[1] & 0x1F) << 8) | u16::from(p[2]);
            if pid == TEST_PMT_PID.value() {
                return i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE;
            }
        }
        panic!("no PMT packet");
    }

    #[test]
    fn collect_pmt_streams_skips_a_pmt_with_a_bad_crc() {
        let mut ts = build_pat_pmt_ts_versioned(&[(0x0100u16, StreamType::H264)], 0, true);
        let control = collect_pmt_streams(&ts);
        assert_eq!(
            control.len(),
            1,
            "control: the intact PMT declares one stream"
        );
        let range = pmt_packet_range(&ts);
        let p = &mut ts[range];
        let section_length = (usize::from(p[6] & 0x0F) << 8) | usize::from(p[7]);
        let crc_at = 5 + 3 + section_length - 4;
        for b in &mut p[crc_at..crc_at + 4] {
            *b ^= 0xFF;
        }
        assert!(
            collect_pmt_streams(&ts).is_empty(),
            "a PMT failing its CRC-32 must not declare streams (collect_pmt_streams docs: malformed sections are skipped)"
        );
    }

    #[test]
    fn collect_pmt_streams_ignores_a_crc_valid_next_generation_pmt_under_a_current_pat() {
        let streams = [(0x0100u16, StreamType::H264)];
        let mut ts = build_pat_pmt_ts_versioned(&streams, 0, true);
        let next = build_pat_pmt_ts_versioned(&streams, 0, false);
        assert_eq!(
            collect_pmt_streams(&ts).len(),
            1,
            "control: current PMT declares one stream"
        );
        let range = pmt_packet_range(&ts);
        let next_range = pmt_packet_range(&next);
        ts[range].copy_from_slice(&next[next_range]);
        assert!(
            collect_pmt_streams(&ts).is_empty(),
            "a PMT with current_next_indicator=0 (CRC valid) must not declare streams"
        );
    }

    #[test]
    fn collect_pmt_streams_ignores_a_next_generation_pmt() {
        let ts = build_pat_pmt_ts_versioned(&[(0x0100u16, StreamType::H264)], 0, false);
        assert!(
            collect_pmt_streams(&ts).is_empty(),
            "current_next_indicator=0 is the NEXT table (13818-1 2.4.4.11), not what the stream carries now"
        );
    }
}

#[cfg(test)]
mod dedup_tests {
    use super::tests::build_pat_pmt_ts;
    use super::*;
    use dvb_si::tables::pmt::StreamType;

    /// A real PMT repeats on the air about every 100 ms (issue #1069 / audit
    /// MD-C2): concatenating the SAME PAT+PMT generation `N` times mirrors
    /// that repetition. `collect_pmt_streams` must record each declared PID
    /// **once**, not once per repetition — the un-deduped Vec is what made
    /// `pids_with_stream_type`'s `Vec` (and every `.contains()` scan over it)
    /// grow without bound over stream length.
    #[test]
    fn repeated_pmt_generations_are_deduped() {
        let one_generation = build_pat_pmt_ts(&[(0x0101, StreamType::H264)]);
        let mut ts = Vec::new();
        for _ in 0..50 {
            ts.extend_from_slice(&one_generation);
        }

        let declared = collect_pmt_streams(&ts);
        assert_eq!(
            declared,
            alloc::vec![DeclaredStream {
                pid: Pid::from_const(0x0101),
                stream_type: StreamType::H264,
            }],
            "50 repetitions of the same PMT generation must dedup to exactly \
             one declared stream, got {} entries: {declared:?}",
            declared.len(),
        );
    }

    /// A PMT version change mid-stream (e.g. a PID's `stream_type` changed
    /// across a version bump) must leave the LATEST declaration standing,
    /// not both — otherwise a caller like `Scte35Check`/`CodecSignallingCheck`
    /// would treat a PID as two stream types at once.
    #[test]
    fn later_pmt_generation_overrides_earlier_declaration_for_same_pid() {
        let first = build_pat_pmt_ts(&[(0x0101, StreamType::H264)]);
        let second = build_pat_pmt_ts(&[(0x0101, StreamType::Hevc)]);
        let mut ts = Vec::new();
        ts.extend_from_slice(&first);
        ts.extend_from_slice(&second);

        let declared = collect_pmt_streams(&ts);
        assert_eq!(
            declared,
            alloc::vec![DeclaredStream {
                pid: Pid::from_const(0x0101),
                stream_type: StreamType::Hevc,
            }],
            "the later PMT generation's stream_type must win for a repeated \
             PID, got {declared:?}",
        );
    }
}
