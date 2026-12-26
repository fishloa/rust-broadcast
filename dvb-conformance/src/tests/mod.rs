mod psi;
mod si;
mod sync_cc;
mod timing;
mod tstd;

use crate::{Config, ConformanceMonitor, Indicator, Priority};
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::Serialize;
use core::time::Duration;
use dvb_si::descriptors::any::DescriptorLoop;
use dvb_si::tables::eit::{EitKind, EitSection};
use dvb_si::tables::nit::{NitKind, NitSection};
use dvb_si::tables::pat::{PatEntry, PatSection};
use dvb_si::tables::pmt::{PmtSection, PmtStream};
use dvb_si::tables::rst::RstSection;
use dvb_si::tables::sdt::{SdtKind, SdtSection};
use dvb_si::tables::tdt::TdtSection;
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{
    AdaptationFieldControl, ContinuityCounter, ScramblingControl, TS_PACKET_SIZE, TsHeader,
};

// ── Helpers ──────────────────────────────────────────────────────────────────
const PID_PAT: u16 = 0x0000;
const PID_CAT: u16 = 0x0001;
const PID_NIT: u16 = 0x0010;
const PID_SDT_BAT: u16 = 0x0011;
const PID_EIT: u16 = 0x0012;
const PID_RST: u16 = 0x0013;
const PID_TDT_TOT: u16 = 0x0014;
const PID_NULL: u16 = 0x1FFF;
fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}
fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}
/// Build a single 188-byte TS packet with the given header and payload.
fn make_ts_packet(
    pid: u16,
    cc: u8,
    pusi: bool,
    has_adaptation: bool,
    adaptation: &[u8],
    payload: &[u8],
) -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    let has_af = has_adaptation || !adaptation.is_empty();
    let header = TsHeader {
        tei: false,
        pusi,
        pid: Pid::from_wire_masked(pid),
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::from_flags(has_af, !payload.is_empty()),
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    };
    header.serialize_into(&mut pkt[..4]).unwrap();
    let mut pos = 4usize;
    if has_adaptation || !adaptation.is_empty() {
        let af_len = adaptation.len() as u8;
        pkt[pos] = af_len;
        pos += 1;
        if af_len > 0 {
            pkt[pos..pos + adaptation.len()].copy_from_slice(adaptation);
            pos += adaptation.len();
        }
    }
    if !payload.is_empty() {
        pkt[pos..pos + payload.len().min(TS_PACKET_SIZE - pos)]
            .copy_from_slice(&payload[..payload.len().min(TS_PACKET_SIZE - pos)]);
    }
    pkt
}
/// Build a TS packet with TEI bit set.
fn make_ts_packet_with_tei(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    let header = TsHeader {
        tei: true,
        pusi: false,
        pid: Pid::from_wire_masked(pid),
        scrambling: ScramblingControl::NotScrambled,
        adaptation_field_control: AdaptationFieldControl::Reserved,
        continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
    };
    header.serialize_into(&mut pkt[..4]).unwrap();
    pkt
}
/// Build a TS packet with scrambling != 0.
fn make_ts_packet_with_scrambling(
    pid: u16,
    cc: u8,
    scrambling: ScramblingControl,
) -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    let header = TsHeader {
        tei: false,
        pusi: false,
        pid: Pid::from_wire_masked(pid),
        scrambling,
        adaptation_field_control: AdaptationFieldControl::PayloadOnly,
        continuity_counter: ContinuityCounter::from_wire_masked(cc),
    };
    header.serialize_into(&mut pkt[..4]).unwrap();
    pkt[4] = 0xAB; // some payload
    pkt
}
/// Encode a 42-bit PCR value (33-bit base + 9-bit extension) into 6 bytes.
/// ISO/IEC 13818-1 §2.4.3.5 — PCR layout:
///   byte 0-3: base[32:0] (33 bits, MSB first)
///   byte 4: reserved(6) | extension[8:7]
///   byte 5: extension[7:0]
fn encode_pcr(base: u64, extension: u16) -> [u8; 6] {
    let mut out = [0u8; 6];
    out[0] = (base >> 25) as u8;
    out[1] = (base >> 17) as u8;
    out[2] = (base >> 9) as u8;
    out[3] = (base >> 1) as u8;
    out[4] = ((base & 1) << 7) as u8 | 0x7E | ((extension >> 8) & 1) as u8;
    out[5] = (extension & 0xFF) as u8;
    out
}
/// Build adaptation field data (WITHOUT the leading length byte —
/// `make_ts_packet` adds that) carrying a PCR, optionally setting the
/// discontinuity_indicator. When `no_payload` is true the adaptation field
/// fills the rest of the packet (af_length = 183) so the data must be padded
/// to 183 bytes.
fn make_pcr_adaptation(
    pcr_base: u64,
    pcr_extension: u16,
    discontinuity: bool,
    no_payload: bool,
) -> Vec<u8> {
    // Flags byte: discontinuity_indicator(bit7) | random_access(bit6) |
    //   ES_priority(bit5) | PCR_flag(bit4) | OPCR_flag(bit3) |
    //   splicing_point(bit2) | transport_private_data(bit1) | extension(bit0)
    let flags: u8 = 0x10 // PCR flag
        | if discontinuity { 0x80 } else { 0x00 };
    let pcr_bytes = encode_pcr(pcr_base, pcr_extension);
    // adaptation_field_data = flags(1) + pcr(6) = 7 bytes
    let data_len: usize = 7;
    let af_data_len = if no_payload {
        // Fill the rest of the 188-byte packet: 188 - 4(header) - 1(af_len byte) = 183
        183usize
    } else {
        data_len
    };
    let mut af = vec![0xFF; af_data_len];
    af[0] = flags;
    af[1..7].copy_from_slice(&pcr_bytes);
    af
}
/// Build a PAT section's wire bytes.
pub(crate) fn build_pat_section(program_map_pids: &[(u16, u16)]) -> Vec<u8> {
    build_pat_section_versioned(program_map_pids, 0)
}
/// Build a PAT section with an explicit `version_number`.
fn build_pat_section_versioned(program_map_pids: &[(u16, u16)], version: u8) -> Vec<u8> {
    let pat = PatSection::new(
        1,
        version,
        true,
        0,
        0,
        program_map_pids
            .iter()
            .map(|&(pn, pid)| PatEntry::new(pn, Pid::from_wire_masked(pid)))
            .collect(),
    );
    let mut buf = vec![0u8; pat.serialized_len()];
    pat.serialize_into(&mut buf).unwrap();
    buf
}
/// Build a PMT section's wire bytes.
pub(crate) fn build_pmt_section(program_number: u16, pcr_pid: u16, es_pids: &[u16]) -> Vec<u8> {
    build_pmt_section_versioned(program_number, pcr_pid, es_pids, 0)
}
/// Build a PMT section with an explicit `version_number`.
fn build_pmt_section_versioned(
    program_number: u16,
    pcr_pid: u16,
    es_pids: &[u16],
    version: u8,
) -> Vec<u8> {
    let pmt = PmtSection::new(
        program_number,
        dvb_si::tables::SectionVersion::new(version, true, 0, 0),
        Pid::try_new(pcr_pid).expect("pid fits the 13-bit field"),
        Default::default(),
        es_pids
            .iter()
            .map(|&pid| {
                PmtStream::new(
                    dvb_si::tables::pmt::StreamType::Mpeg2Video,
                    Pid::from_wire_masked(pid),
                    Default::default(),
                )
            })
            .collect(),
    );
    let mut buf = vec![0u8; pmt.serialized_len()];
    pmt.serialize_into(&mut buf).unwrap();
    buf
}
/// Packetise a section into 188-byte TS packets.
fn packetise_section(pid: u16, section: &[u8]) -> Vec<[u8; TS_PACKET_SIZE]> {
    extern crate std;
    std::thread_local! {
        static NEXT_CC: core::cell::RefCell<alloc::collections::BTreeMap<u16, ContinuityCounter>> =
            const { core::cell::RefCell::new(alloc::collections::BTreeMap::new()) };
    }
    let cc = NEXT_CC.with(|m| {
        m.borrow()
            .get(&pid)
            .copied()
            .unwrap_or(ContinuityCounter::ZERO)
    });
    let mut pktizer = SectionPacketiser::with_continuity(Pid::from_wire_masked(pid), cc);
    let packets = pktizer.packetise(&[section]);
    NEXT_CC.with(|m| m.borrow_mut().insert(pid, pktizer.continuity_counter()));
    packets
}
/// Corrupt the trailing CRC-32 of a long-form section so it still parses but
/// fails CRC validation (indicator 2.2). Per W-CONF-1 (#1096) such a section
/// must not count as presence for 1.3.a / 1.5.a.
fn corrupt_crc(section: &mut [u8]) {
    let len = section.len();
    section[len - 1] ^= 0xFF;
}
fn refresh_crc(section: &mut [u8]) {
    let body = section.len() - 4;
    let crc = broadcast_common::crc32_mpeg2::compute(&section[..body]);
    section[body..].copy_from_slice(&crc.to_be_bytes());
}
/// Feed packets to the monitor and collect all events.
fn feed_all(
    monitor: &mut ConformanceMonitor,
    packets: &[[u8; TS_PACKET_SIZE]],
    base_t: Duration,
    delta: Duration,
) -> Vec<crate::ConformanceEvent> {
    let mut all = Vec::new();
    for (i, pkt) in packets.iter().enumerate() {
        let t = base_t + delta * i as u32;
        let events = monitor.feed(pkt, t);
        all.extend(events.to_vec());
    }
    all
}
fn has_indicator(events: &[crate::ConformanceEvent], indicator: Indicator) -> bool {
    events.iter().any(|e| e.indicator == indicator)
}
/// Acquire sync by feeding 5 good packets.
fn acquire_sync(monitor: &mut ConformanceMonitor) {
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, false, false, &[], &[]);
        monitor.feed(&pkt, ms(i as u64));
    }
}
/// Build a minimal PES header that signals PTS present (PTS_DTS_flags = 0b10).
/// Layout: 00 00 01 [stream_id] [PES_packet_length_hi] [PES_packet_length_lo]
///         [flags_byte: '10' + scrambling + priority + ...]
///         [PTS_DTS_flags_byte + other flags]
///         [5 bytes PTS placeholder]
fn make_pes_header_with_pts(stream_id: u8, pes_packet_length: u16) -> Vec<u8> {
    vec![
        0x00, // prefix byte 0
        0x00, // prefix byte 1
        0x01, // prefix byte 2
        stream_id,
        (pes_packet_length >> 8) as u8,
        (pes_packet_length & 0xFF) as u8,
        // Byte 6: leading `10` marker, then zero for PES_scrambling_control
        //   (2 bits), PES_priority, data_alignment_indicator, copyright and
        //   original_or_copy = 0b1000_0000 = 0x80
        0x80,
        // Byte 7: PTS_DTS_flags(10) + ESCR_flag(0) + ES_rate_flag(0) +
        //   DSM_trick_mode(0) + additional_copy_info(0) + PES_CRC(0) +
        //   PES_extension(0) = 0b1000_0000 = 0x80
        0x80,
        // Byte 8: PES_header_data_length (5 bytes for PTS only)
        5,
        // 5 bytes of PTS placeholder (33-bit PTS encoded across 5 bytes).
        // Use value 0 for simplicity — we only care about presence, not value.
        0x21, // '0010' + PTS[32:30] + marker '1'
        0x00, // PTS[29:22]
        0x01, // PTS[21:15] + marker '1' (partial)
        0x00, // PTS[14:7]
        0x01, // PTS[6:0] + marker '1'
    ]
}
/// Build a PES header WITHOUT PTS (PTS_DTS_flags = 0b00).
fn make_pes_header_without_pts(stream_id: u8, pes_packet_length: u16) -> Vec<u8> {
    vec![
        0x00,
        0x00,
        0x01,
        stream_id,
        (pes_packet_length >> 8) as u8,
        (pes_packet_length & 0xFF) as u8,
        0x80, // '10' marker
        0x00, // PTS_DTS_flags = 00
        0,    // PES_header_data_length = 0
    ]
}
/// Set up a monitor with sync + PAT + PMT referencing ES PID `es_pid`.
/// Returns the PMT PID.
fn setup_monitor_with_es(monitor: &mut ConformanceMonitor, es_pid: u16) -> u16 {
    let pmt_pid: u16 = 0x0100;
    acquire_sync(monitor);

    let pat_section = build_pat_section(&[(1, pmt_pid)]);
    let pat_packets = packetise_section(PID_PAT, &pat_section);
    feed_all(monitor, &pat_packets, ms(5), ms(1));

    let pmt_section = build_pmt_section(1, 0x1FFF, &[es_pid]);
    let pmt_packets = packetise_section(pmt_pid, &pmt_section);
    feed_all(monitor, &pmt_packets, ms(10), ms(1));

    pmt_pid
}

// ── 1.2 Sync_byte_error ─────────────────────────────────────────────────────
/// Build a CRC-valid minimal CAT section (table_id 0x01, empty descriptor
/// loop). Long-form: 3-byte header + table_id_extension(2) + version/cni(1) +
/// section_number(1) + last_section_number(1) + CRC-32/MPEG-2(4) = 12 bytes.
fn build_valid_cat_section() -> Vec<u8> {
    let mut cat = vec![
        0x01, // table_id = CAT
        0xB0, 0x09, // ssi=1, '0', reserved=11, section_length=9
        0xFF, 0xFF, // table_id_extension (reserved for CAT)
        0xC1, // reserved=11, version=0, current_next_indicator=1
        0x00, // section_number
        0x00, // last_section_number
    ];
    let crc = broadcast_common::crc32_mpeg2::compute(&cat);
    cat.extend_from_slice(&crc.to_be_bytes());
    cat
}
/// Build an SDT_actual section's wire bytes.
fn build_sdt_actual_section() -> Vec<u8> {
    let sdt = SdtSection::new(
        SdtKind::Actual,
        1,
        dvb_si::tables::SectionVersion::new(0, true, 0, 0),
        1,
        vec![],
    );
    let mut buf = vec![0u8; sdt.serialized_len()];
    sdt.serialize_into(&mut buf).unwrap();
    buf
}
/// Build a NIT_actual section's wire bytes.
fn build_nit_actual_section() -> Vec<u8> {
    let nit = NitSection::new(
        NitKind::Actual,
        1,
        dvb_si::tables::SectionVersion::new(0, true, 0, 0),
        DescriptorLoop::new(&[]),
        vec![],
    );
    let mut buf = vec![0u8; nit.serialized_len()];
    nit.serialize_into(&mut buf).unwrap();
    buf
}
/// Build an EIT P/F actual section's wire bytes.
fn build_eit_pf_actual_section() -> Vec<u8> {
    build_eit_pf_section(0, 1)
}
/// Build an EIT P/F actual section with an explicit section number and service.
pub(crate) fn build_eit_pf_section(section_number: u8, service_id: u16) -> Vec<u8> {
    let eit = EitSection::new(
        EitKind::PresentFollowingActual,
        dvb_si::tables::eit::TABLE_ID_PF_ACTUAL,
        service_id,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        1,
        1,
        0,
        dvb_si::tables::eit::TABLE_ID_PF_ACTUAL,
        vec![],
    );
    let mut buf = vec![0u8; eit.serialized_len()];
    eit.serialize_into(&mut buf).unwrap();
    buf
}
/// Build a TDT section's wire bytes.
fn build_tdt_section() -> Vec<u8> {
    let tdt = TdtSection::new([0x00, 0x00, 0x00, 0x00, 0x00]);
    let mut buf = vec![0u8; tdt.serialized_len()];
    tdt.serialize_into(&mut buf).unwrap();
    buf
}
/// Build an (empty) RST section's wire bytes — short-form, no CRC.
fn build_rst_section() -> Vec<u8> {
    let rst = RstSection::new(vec![]);
    let mut buf = vec![0u8; rst.serialized_len()];
    rst.serialize_into(&mut buf).unwrap();
    buf
}

// ── 3.2 SDT_actual repetition ────────────────────────────────────────────────
/// Build a large PSI section (~900 bytes) that exceeds TBsys capacity (512
/// bytes). When fed in rapid succession without giving TBsys time to drain
/// (1 Mbit/s = 125 KB/s), the buffer overflows.
fn build_large_pat_section() -> Vec<u8> {
    // A PAT with many entries to push section size above 512 bytes.
    // Each PAT entry is 4 bytes; 120 entries ≈ 480 bytes, plus header ≈ 8
    // bytes, total ≈ 488 bytes. We need >512 to overflow in one shot.
    // Actually the PAT is packetized across TS packets, so the section bytes
    // arrive in ~184-byte chunks. TBsys must drain between them.
    // For a 900-byte section, 5 packets @ 184 bytes = 920 bytes total.
    // At 125 KB/s drain and 40 µs spacing, drain per packet = 5 bytes.
    // After 5 packets: 920 - 5*5 = 895 bytes > 512 → overflow.
    let mut entries = Vec::new();
    for i in 0u16..200 {
        entries.push(PatEntry::new(
            i,
            Pid::try_new(0x0100 + i).expect("pid fits the 13-bit field"),
        ));
    }
    let pat = PatSection::new(1, 0, true, 0, 0, entries);
    let mut buf = vec![0u8; pat.serialized_len()];
    pat.serialize_into(&mut buf).unwrap();
    buf
}
/// Build a NIT_actual section with a specific section_number.
fn build_nit_actual_section_numbered(section_number: u8) -> Vec<u8> {
    let nit = NitSection::new(
        NitKind::Actual,
        1,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        DescriptorLoop::new(&[]),
        vec![],
    );
    let mut buf = vec![0u8; nit.serialized_len()];
    nit.serialize_into(&mut buf).unwrap();
    buf
}
/// Build an SDT_actual section with a specific section_number.
fn build_sdt_actual_section_numbered(section_number: u8) -> Vec<u8> {
    let sdt = SdtSection::new(
        SdtKind::Actual,
        1,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        1,
        vec![],
    );
    let mut buf = vec![0u8; sdt.serialized_len()];
    sdt.serialize_into(&mut buf).unwrap();
    buf
}
/// Build an EIT P/F actual section with specific section_number and sub-table key.
fn build_eit_pf_actual_section_keyed(
    section_number: u8,
    service_id: u16,
    ts_id: u16,
    onw_id: u16,
) -> Vec<u8> {
    let eit = EitSection::new(
        EitKind::PresentFollowingActual,
        dvb_si::tables::eit::TABLE_ID_PF_ACTUAL,
        service_id,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        ts_id,
        onw_id,
        0,
        dvb_si::tables::eit::TABLE_ID_PF_ACTUAL,
        vec![],
    );
    let mut buf = vec![0u8; eit.serialized_len()];
    eit.serialize_into(&mut buf).unwrap();
    buf
}
/// Build an NIT_other section (table_id 0x41) with specific section_number.
fn build_nit_other_section(section_number: u8) -> Vec<u8> {
    let nit = NitSection::new(
        NitKind::Other,
        1,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        DescriptorLoop::new(&[]),
        vec![],
    );
    let mut buf = vec![0u8; nit.serialized_len()];
    nit.serialize_into(&mut buf).unwrap();
    buf
}
/// Build an SDT_other section (table_id 0x46) with specific section_number.
fn build_sdt_other_section(section_number: u8) -> Vec<u8> {
    let sdt = SdtSection::new(
        SdtKind::Other,
        1,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        1,
        vec![],
    );
    let mut buf = vec![0u8; sdt.serialized_len()];
    sdt.serialize_into(&mut buf).unwrap();
    buf
}
/// Build an EIT P/F other section (table_id 0x4F) with specific section_number.
fn build_eit_other_section(section_number: u8) -> Vec<u8> {
    let eit = EitSection::new(
        EitKind::PresentFollowingOther,
        dvb_si::tables::eit::TABLE_ID_PF_OTHER,
        1,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        1,
        1,
        0,
        dvb_si::tables::eit::TABLE_ID_PF_OTHER,
        vec![],
    );
    let mut buf = vec![0u8; eit.serialized_len()];
    eit.serialize_into(&mut buf).unwrap();
    buf
}

// ── SiMinGapError (25 ms min-gap) ─────────────────────────────────────────
struct Rig {
    m: ConformanceMonitor,
    events: Vec<crate::ConformanceEvent>,
    null_cc: u8,
    t: u64,
}
impl Rig {
    fn new() -> Self {
        let mut r = Self {
            m: ConformanceMonitor::new(core::num::NonZeroUsize::MAX),
            events: Vec::new(),
            null_cc: 0,
            t: 0,
        };
        for _ in 0..6 {
            r.null();
        }
        r
    }

    fn feed(&mut self, pkt: &[u8], at_ms: u64) {
        self.t = self.t.max(at_ms);
        let ev = self.m.feed(pkt, ms(at_ms));
        self.events.extend(ev.iter().cloned());
    }

    fn null(&mut self) {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = 0x1F;
        p[2] = 0xFF;
        p[3] = 0x10 | (self.null_cc & 0x0F);
        self.null_cc = self.null_cc.wrapping_add(1);
        let t = self.t;
        self.feed(&p, t);
    }

    fn idle_until(&mut self, end_ms: u64) {
        while self.t + 50 <= end_ms {
            let t = self.t + 50;
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = 0x1F;
            p[2] = 0xFF;
            p[3] = 0x10 | (self.null_cc & 0x0F);
            self.null_cc = self.null_cc.wrapping_add(1);
            self.feed(&p, t);
        }
    }

    fn count(&self, i: Indicator) -> usize {
        self.events.iter().filter(|e| e.indicator == i).count()
    }
}
fn rig_pat_bytes(programs: &[(u16, u16)]) -> Vec<u8> {
    let pat = PatSection::new(
        1,
        0,
        true,
        0,
        0,
        programs
            .iter()
            .map(|&(n, p)| PatEntry::new(n, Pid::try_new(p).expect("pid fits the 13-bit field")))
            .collect(),
    );
    let mut b = vec![0u8; pat.serialized_len()];
    pat.serialize_into(&mut b).unwrap();
    b
}
fn rig_nit_bytes(kind: NitKind, section_number: u8) -> Vec<u8> {
    let nit = NitSection::new(
        kind,
        1,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        DescriptorLoop::new(&[]),
        vec![],
    );
    let mut b = vec![0u8; nit.serialized_len()];
    nit.serialize_into(&mut b).unwrap();
    b
}
fn rig_eit_pf_bytes(section_number: u8, service_id: u16) -> Vec<u8> {
    let eit = EitSection::new(
        EitKind::PresentFollowingActual,
        dvb_si::tables::eit::TABLE_ID_PF_ACTUAL,
        service_id,
        dvb_si::tables::SectionVersion::new(0, true, section_number, 0),
        1,
        1,
        0,
        dvb_si::tables::eit::TABLE_ID_PF_ACTUAL,
        vec![],
    );
    let mut b = vec![0u8; eit.serialized_len()];
    eit.serialize_into(&mut b).unwrap();
    b
}
fn rig_send(rig: &mut Rig, pz: &mut SectionPacketiser, section: &[u8], at_ms: u64) {
    for p in pz.packetise(&[section]) {
        rig.feed(&p, at_ms);
    }
}
fn pcr_only_packet(pid: u16, cc: u8, pcr_ticks: u64) -> [u8; TS_PACKET_SIZE] {
    let base = pcr_ticks / 300;
    let ext = (pcr_ticks % 300) as u16;
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = ((pid >> 8) as u8) & 0x1F;
    p[2] = pid as u8;
    p[3] = 0x20 | (cc & 0x0F);
    p[4] = 183;
    p[5] = 0x10;
    p[6] = (base >> 25) as u8;
    p[7] = (base >> 17) as u8;
    p[8] = (base >> 9) as u8;
    p[9] = (base >> 1) as u8;
    p[10] = (((base & 1) << 7) as u8) | 0x7E | ((ext >> 8) & 1) as u8;
    p[11] = (ext & 0xFF) as u8;
    p
}
/// Build a payload-free 188-byte packet on `pid` (adaptation-field only), so
/// only the per-PID TBn model sees it: the SI/TBsys path needs payload.
fn tbn_packet(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
    let af = [0u8; 183];
    make_ts_packet(pid, cc, false, true, &af, &[])
}
/// Feed `packets` payload-free 188-byte packets on `pid` `step_us` apart,
/// starting at 10 ms, on a fresh monitor, and return every event raised.
fn tbn_cbr_events(pid: u16, step_us: u64, packets: u64) -> Vec<crate::ConformanceEvent> {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..packets {
        let t = ms(10) + Duration::from_micros(i * step_us);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }
    events
}
/// Burst `pid` far above its leak estimate after a slow warm-up that pins the
/// estimate to its 125 kB/s floor, then return every event raised.
fn tbn_burst_events(pid: u16) -> Vec<crate::ConformanceEvent> {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..20u64 {
        let t = ms(10 + i * 100);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }
    for i in 0..12_000u64 {
        let t = ms(2_000) + Duration::from_micros(i * 100);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }
    events
}
/// Feed 7 s of a healthy multiplex on an epoch-based clock: PAT and PMT every
/// 200 ms and the referenced ES PID every 100 ms. `pcr_bearing` makes the ES
/// packets carry a PCR advancing in step with the clock, so the run also
/// crosses the 5 s PID window with PCR checks active.
fn healthy_stream_events(pcr_bearing: bool) -> Vec<crate::ConformanceEvent> {
    const EPOCH_BASE_NS: u64 = 1_700_000_000_000_000_000;
    let at = |offset_ms: u64| Duration::from_nanos(EPOCH_BASE_NS + offset_ms * 1_000_000);

    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0..5u8 {
        monitor.feed(
            &make_ts_packet(0x0300, i, false, false, &[], &[]),
            at(u64::from(i)),
        );
    }

    let pat = build_pat_section(&[(1, 0x0100)]);
    let pmt = build_pmt_section(1, 0x1FFF, &[0x0200]);
    let mut events = Vec::new();
    let mut cc = 0u8;
    for t in (5..=7_005u64).step_by(100) {
        let pkt = if pcr_bearing {
            pcr_only_packet(0x0200, cc, 2_700_000 + (t - 5) * 27_000)
        } else {
            make_ts_packet(0x0200, cc, false, false, &[], &[0xAB])
        };
        events.extend(monitor.feed(&pkt, at(t)).to_vec());
        cc = cc.wrapping_add(1);

        if (t - 5) % 200 == 0 {
            events.extend(feed_all(
                &mut monitor,
                &packetise_section(PID_PAT, &pat),
                at(t + 10),
                ms(1),
            ));
            events.extend(feed_all(
                &mut monitor,
                &packetise_section(0x0100, &pmt),
                at(t + 20),
                ms(1),
            ));
        }
    }
    events
}
/// A packet on an unrelated PID, at `t`, used to drive every timeout check.
fn probe(monitor: &mut ConformanceMonitor, t: Duration) -> Vec<crate::ConformanceEvent> {
    monitor
        .feed(&make_ts_packet(0x0300, 0, false, false, &[], &[0xAB]), t)
        .to_vec()
}
fn pat_presence_fires(probe_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let pat = build_pat_section(&[(1, 0x0100)]);
    feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat),
        ms(5),
        ms(1),
    );
    has_indicator(&probe(&mut monitor, ms(probe_ms)), Indicator::PatError2)
}
fn pmt_presence_fires(probe_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let pat = build_pat_section(&[(1, 0x0100)]);
    feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat),
        ms(5),
        ms(1),
    );
    let pmt = build_pmt_section(1, 0x1FFF, &[0x0200]);
    feed_all(
        &mut monitor,
        &packetise_section(0x0100, &pmt),
        ms(10),
        ms(1),
    );
    has_indicator(&probe(&mut monitor, ms(probe_ms)), Indicator::PmtError2)
}
fn pid_absence_fires(probe_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let pat = build_pat_section(&[(1, 0x0100)]);
    feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat),
        ms(5),
        ms(1),
    );
    let pmt = build_pmt_section(1, 0x1FFF, &[0x0200]);
    feed_all(
        &mut monitor,
        &packetise_section(0x0100, &pmt),
        ms(10),
        ms(1),
    );
    has_indicator(&probe(&mut monitor, ms(probe_ms)), Indicator::PidError)
}
fn si_repetition_fires(probe_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let nit = build_nit_actual_section();
    feed_all(
        &mut monitor,
        &packetise_section(PID_NIT, &nit),
        ms(5),
        ms(1),
    );
    has_indicator(
        &probe(&mut monitor, ms(probe_ms)),
        Indicator::SiRepetitionError,
    )
}
fn unreferenced_fires(probe_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let pkt = make_ts_packet(0x0400, 0, false, false, &[], &[0xAB]);
    monitor.feed(&pkt, ms(5));
    probe(&mut monitor, ms(probe_ms)).iter().any(|e| {
        e.indicator == Indicator::UnreferencedPid && e.pid == Some(Pid::from_wire_masked(0x0400))
    })
}
fn pcr_repetition_fires(gap_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    monitor.feed(&pcr_only_packet(0x0200, 0, 27_000_000), ms(0));
    has_indicator(
        monitor.feed(&pcr_only_packet(0x0200, 1, 29_700_000), ms(gap_ms)),
        Indicator::PcrRepetitionError,
    )
}
fn pcr_discontinuity_fires(second_ticks: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    monitor.feed(&pcr_only_packet(0x0200, 0, 27_000_000), ms(0));
    has_indicator(
        monitor.feed(&pcr_only_packet(0x0200, 1, second_ticks), ms(50)),
        Indicator::PcrDiscontinuityError,
    )
}
fn pts_gap_fires(second_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    let es_pid: u16 = 0x0200;
    setup_monitor_with_es(&mut monitor, es_pid);
    let pes = make_pes_header_with_pts(0xE0, 10);
    monitor.feed(&make_ts_packet(es_pid, 0, true, false, &[], &pes), ms(20));
    has_indicator(
        monitor.feed(
            &make_ts_packet(es_pid, 1, true, false, &[], &pes),
            ms(second_ms),
        ),
        Indicator::PtsError,
    )
}
fn other_repetition_fires(second_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let section = build_sdt_other_section(0);
    feed_all(
        &mut monitor,
        &packetise_section(PID_SDT_BAT, &section),
        ms(5),
        ms(1),
    );
    has_indicator(
        &feed_all(
            &mut monitor,
            &packetise_section(PID_SDT_BAT, &section),
            ms(second_ms),
            ms(1),
        ),
        Indicator::SdtOtherError,
    )
}
fn eit_pf_pairing_fires(probe_ms: u64) -> bool {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let sec0 = build_eit_pf_actual_section_keyed(0, 1, 1, 1);
    feed_all(
        &mut monitor,
        &packetise_section(PID_EIT, &sec0),
        ms(5),
        ms(1),
    );
    has_indicator(&probe(&mut monitor, ms(probe_ms)), Indicator::EitPfError)
}
/// A PUSI packet whose TS payload is exactly `payload` bytes (the rest of the
/// packet is adaptation-field stuffing).
fn pusi_payload_packet(pid: u16, cc: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
    assert!(payload.len() <= 183, "payload must fit one TS packet");
    let af = vec![0u8; TS_PACKET_SIZE - 5 - payload.len()];
    make_ts_packet(pid, cc, true, true, &af, payload)
}
