use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;
use mpeg_ts::pid::Pid;

use broadcast_core::Serialize;
use dvb_si::descriptors::any::DescriptorLoop;
use dvb_si::tables::eit::{EitKind, EitSection};
use dvb_si::tables::nit::{NitKind, NitSection};
use dvb_si::tables::pat::{PatEntry, PatSection};
use dvb_si::tables::pmt::{PmtSection, PmtStream};
use dvb_si::tables::rst::RstSection;
use dvb_si::tables::sdt::{SdtKind, SdtSection};
use dvb_si::tables::tdt::TdtSection;
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::ts::{
    AdaptationFieldControl, ContinuityCounter, ScramblingControl, TS_PACKET_SIZE, TsHeader,
};

use crate::{Config, ConformanceMonitor, Indicator, Priority};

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
        // Byte 6: marker bits '10' + PES_scrambling_control(00) +
        //   PES_priority(0) + data_alignment_indicator(0) + copyright(0) +
        //   original_or_copy(0) = 0b1000_0000 = 0x80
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

#[test]
fn sync_byte_error_trips_on_bad_sync() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    let mut pkt = make_ts_packet(PID_PAT, 0, true, false, &[], &[0x00]);
    pkt[0] = 0x00; // bad sync

    let events = monitor.feed(&pkt, ms(0));
    assert!(has_indicator(events, Indicator::SyncByteError));
}

#[test]
fn sync_byte_error_absent_on_good_sync() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..6 {
        let pkt = make_ts_packet(0x100, i, false, false, &[], &[]);
        let events = monitor.feed(&pkt, ms(i as u64));
        assert!(!has_indicator(events, Indicator::SyncByteError));
    }
}

// ── 1.1 TS_sync_loss ────────────────────────────────────────────────────────

#[test]
fn ts_sync_loss_after_bad_run_then_reacquire() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, false, false, &[], &[]);
        monitor.feed(&pkt, ms(i as u64));
    }
    assert!(monitor.stats().in_sync);

    let mut bad = [0u8; TS_PACKET_SIZE];
    bad[0] = 0x00;
    let events1 = monitor.feed(&bad, ms(5));
    assert!(!has_indicator(events1, Indicator::TsSyncLoss));
    let events2 = monitor.feed(&bad, ms(6));
    assert!(has_indicator(events2, Indicator::TsSyncLoss));
    assert!(!monitor.stats().in_sync);

    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, (5 + i) & 0x0F, false, false, &[], &[]);
        monitor.feed(&pkt, ms(7 + i as u64));
    }
    assert!(monitor.stats().in_sync);
}

#[test]
fn ts_sync_loss_not_emitted_while_in_sync() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..10 {
        let pkt = make_ts_packet(0x100, i, false, false, &[], &[]);
        let events = monitor.feed(&pkt, ms(i as u64));
        assert!(!has_indicator(events, Indicator::TsSyncLoss));
    }
}

// ── 1.4 Continuity_count_error ──────────────────────────────────────────────

#[test]
fn cc_error_trips_on_jump() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Establish a payload-bearing run on a fresh PID with correctly incrementing
    // continuity counters: 0 → 1 must NOT trip (control).
    let init = make_ts_packet(0x200, 0, false, false, &[], &[0xAB]);
    monitor.feed(&init, ms(5));
    let ok = make_ts_packet(0x200, 1, false, false, &[], &[0xAB]);
    assert!(
        !has_indicator(monitor.feed(&ok, ms(6)), Indicator::ContinuityCountError),
        "a correct +1 increment on a payload packet must not trip"
    );

    // Now a genuine jump on a payload packet: last_cc = 1, expected 2, got 5.
    let jump = make_ts_packet(0x200, 5, false, false, &[], &[0xAB]);
    let events = monitor.feed(&jump, ms(7));
    assert!(has_indicator(events, Indicator::ContinuityCountError));
}

#[test]
fn cc_correct_increment_no_error() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, true, false, &[], &[0xAB]);
        monitor.feed(&pkt, ms(i as u64));
    }
    let pkt = make_ts_packet(0x100, 5, true, false, &[], &[0xAB]);
    let events = monitor.feed(&pkt, ms(5));
    assert!(!has_indicator(events, Indicator::ContinuityCountError));
}

// #956: a "duplicate" is legal ONLY when it is byte-identical to its
// predecessor (PCR excepted) — ISO/IEC 13818-1:2023 §2.4.3.3. These three
// tests pin that rule directly (a same-CC repeat with a genuinely different
// payload is a real error, not a duplicate) alongside the still-legal
// byte-identical case and the "at most 2 consecutive duplicates" rule.

#[test]
fn cc_single_duplicate_is_legal() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, true, false, &[], &[0xAB]);
        monitor.feed(&pkt, ms(i as u64));
    }

    // Same CC (4) AND byte-identical payload (0xAB) as the last packet —
    // a genuine legal duplicate per §2.4.3.3.
    let pkt = make_ts_packet(0x100, 4, true, false, &[], &[0xAB]);
    let events = monitor.feed(&pkt, ms(5));
    assert!(!has_indicator(events, Indicator::ContinuityCountError));
}

#[test]
fn cc_same_cc_different_payload_is_error() {
    // #956 regression: repeating the previous CC is legal only when the
    // packet is byte-identical (PCR excepted). A same-CC repeat whose
    // payload has genuinely changed is a real continuity fault, not a
    // duplicate — this used to be silently accepted.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, true, false, &[], &[0xAB]);
        monitor.feed(&pkt, ms(i as u64));
    }

    let pkt = make_ts_packet(0x100, 4, true, false, &[], &[0xCD]);
    let events = monitor.feed(&pkt, ms(5));
    assert!(
        has_indicator(events, Indicator::ContinuityCountError),
        "same CC with a genuinely different payload must raise Continuity_count_error"
    );
}

#[test]
fn cc_double_duplicate_is_error() {
    // §2.4.3.3: "duplicate packets may be sent as two, and only two,
    // consecutive transport stream packets of the same PID" — a THIRD
    // repeat of the same (CC, payload) pair is itself an error, even though
    // each individual repeat is byte-identical.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, true, false, &[], &[0xAB]);
        monitor.feed(&pkt, ms(i as u64));
    }
    let pkt1 = make_ts_packet(0x100, 4, true, false, &[], &[0xAB]);
    let events1 = monitor.feed(&pkt1, ms(5));
    assert!(
        !has_indicator(events1, Indicator::ContinuityCountError),
        "the first legal duplicate must not raise an error"
    );
    let pkt2 = make_ts_packet(0x100, 4, true, false, &[], &[0xAB]);
    let events2 = monitor.feed(&pkt2, ms(6));
    assert!(
        has_indicator(events2, Indicator::ContinuityCountError),
        "a second consecutive duplicate of the same CC must raise Continuity_count_error"
    );
}

#[test]
fn cc_no_payload_holds_cc() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, false, false, &[], &[]);
        monitor.feed(&pkt, ms(i as u64));
    }
    let pkt = make_ts_packet(0x100, 4, false, true, &[0x00], &[]);
    let events = monitor.feed(&pkt, ms(5));
    assert!(!has_indicator(events, Indicator::ContinuityCountError));
}

#[test]
fn cc_discontinuity_indicator_skips_check() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, false, false, &[], &[]);
        monitor.feed(&pkt, ms(i as u64));
    }
    let af = [0x80]; // discontinuity_indicator set
    let pkt = make_ts_packet(0x100, 7, false, true, &af, &[]);
    let events = monitor.feed(&pkt, ms(5));
    assert!(!has_indicator(events, Indicator::ContinuityCountError));
}

#[test]
fn cc_null_pid_skipped() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, false, false, &[], &[]);
        monitor.feed(&pkt, ms(i as u64));
    }
    let pkt = make_ts_packet(PID_NULL, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, ms(5));
    assert!(!has_indicator(events, Indicator::ContinuityCountError));
}

// ── 1.3.a PAT_error_2 ───────────────────────────────────────────────────────

#[test]
fn pat_error_wrong_table_id() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let mut section = build_pat_section(&[(1, 0x100)]);
    section[0] = 0x01; // wrong table_id
    refresh_crc(&mut section);

    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(has_indicator(&events, Indicator::PatError2));
}

#[test]
fn pat_error_scrambling() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let mut pkt = make_ts_packet(PID_PAT, 0, true, false, &[], &[0x00]);
    pkt[3] = (pkt[3] & !0xC0) | 0x40; // scrambling = 01

    let events = monitor.feed(&pkt, ms(5));
    assert!(has_indicator(events, Indicator::PatError2));
}

#[test]
fn pat_error_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // 1.3.a is a *section* presence check: no table_id 0x00 section has
    // occurred since sync, so an in-sync payload past the 500 ms interval
    // raises PAT_error_2.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[0xAB]);
    let events = monitor.feed(&pkt, ms(600));
    assert!(has_indicator(events, Indicator::PatError2));
}

#[test]
fn pat_error_timeout_when_sections_never_complete() {
    // W-CONF-1 (#1096): 1.3.a counts *sections* with table_id 0x00, so PID
    // 0x0000 must not look present merely because packets keep arriving on it.
    // Every packet here starts a section that its continuation packets never
    // deliver, so no section reassembles: 2.2 stays silent (nothing completes,
    // so there is no CRC to mismatch) while 1.3.a must still fire.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_pat_section(&[(1, 0x100)]);
    let chunk = &section[..section.len().min(184)];
    let mut events = Vec::new();
    for i in 0..5u64 {
        let mut pkt = [0u8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = if i > 0 { 0x40 } else { 0x00 }; // pusi each time: fresh, never-finished section
        pkt[2] = 0x00;
        pkt[3] = 0x10 | ((i as u8) & 0x0F); // payload only, incrementing cc
        pkt[4..4 + chunk.len()].copy_from_slice(chunk);
        events.extend(monitor.feed(&pkt, ms(1 + i * 100)).to_vec());
    }
    assert!(
        !has_indicator(&events, Indicator::CrcError),
        "no section completes here, so 2.2 must stay silent: {events:#?}"
    );

    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[0xAB]);
    let tail = monitor.feed(&pkt, ms(1_000));
    assert!(
        has_indicator(tail, Indicator::PatError2),
        "payload on PID 0x0000 that never assembles into a section must not          count as PAT presence: {tail:#?}"
    );
}

#[test]
fn pat_error_timeout_when_all_sections_fail_crc() {
    // W-CONF-1 (#1096): a PID 0x0000 whose every section fails CRC never
    // completes a *valid* PAT section, so 1.3.a must still fire. Previously the
    // timer was reset by any payload-bearing packet on the PID, so a stream no
    // decoder can acquire was never reported.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut section = build_pat_section(&[(1, 0x100)]);
    corrupt_crc(&mut section);
    let mut events = Vec::new();
    for i in 0..5u64 {
        let packets = packetise_section(PID_PAT, &section);
        events.extend(feed_all(&mut monitor, &packets, ms(1 + i * 100), ms(1)));
    }
    // 2.2 still reports the CRC fault itself.
    assert!(has_indicator(&events, Indicator::CrcError));

    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[0xAB]);
    let tail = monitor.feed(&pkt, ms(1_000));
    assert!(
        has_indicator(tail, Indicator::PatError2),
        "CRC-failing PAT sections must not count as presence: {tail:#?}"
    );
}

#[test]
fn pat_error_timeout_when_sections_carry_wrong_table_id() {
    // W-CONF-1 (#1096): sections completing on PID 0x0000 with a table_id other
    // than 0x00 are not "sections with table_id 0x00", so 1.3.a's presence
    // condition remains unmet.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // One table_id 0x01 section at t=5ms trips PAT_error_2 per section (the
    // wrong-table_id dimension of 1.3.a).
    let mut section = build_pat_section(&[(1, 0x100)]);
    section[0] = 0x01; // wrong table_id
    refresh_crc(&mut section);
    let packets = packetise_section(PID_PAT, &section);
    let first = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert_eq!(
        first
            .iter()
            .filter(|e| e.indicator == Indicator::PatError2)
            .count(),
        1
    );

    // Past 1.3.a's interval with no further section on PID 0x0000: the presence
    // dimension must also fire. A timer that any completed section refreshed
    // would stay silent.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[0xAB]);
    let tail = monitor.feed(&pkt, ms(600));
    let presence: Vec<_> = tail
        .iter()
        .filter(|e| e.indicator == Indicator::PatError2)
        .collect();
    assert_eq!(
        presence.len(),
        1,
        "a wrong-table_id section must not refresh 1.3.a's presence timer: {tail:#?}"
    );
}

#[test]
fn pat_compliant_no_error() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    let section = build_pat_section(&[(1, 0x100)]);
    let packets = packetise_section(PID_PAT, &section);

    acquire_sync(&mut monitor);

    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::PatError2));

    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, ms(20));
    assert!(!has_indicator(events, Indicator::PatError2));
}

// ── 1.5.a PMT_error_2 ───────────────────────────────────────────────────────

#[test]
fn pmt_error_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    let section = build_pat_section(&[(1, 0x100)]);
    let packets = packetise_section(PID_PAT, &section);

    acquire_sync(&mut monitor);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, ms(600));
    assert!(has_indicator(events, Indicator::PmtError2));
}

#[test]
fn pmt_error_scrambling() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    let section = build_pat_section(&[(1, 0x100)]);
    let packets = packetise_section(PID_PAT, &section);
    acquire_sync(&mut monitor);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    let mut pkt = make_ts_packet(0x100, 5, false, false, &[], &[]);
    pkt[3] = (pkt[3] & !0xC0) | 0x40; // scrambling = 01
    let events = monitor.feed(&pkt, ms(10));
    assert!(has_indicator(events, Indicator::PmtError2));
}

#[test]
fn pmt_compliant_no_error() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    let pat_section = build_pat_section(&[(1, 0x100)]);
    let pat_packets = packetise_section(PID_PAT, &pat_section);

    acquire_sync(&mut monitor);
    feed_all(&mut monitor, &pat_packets, ms(5), ms(1));

    let pmt_section = build_pmt_section(1, 0x1FFF, &[]);
    let pmt_packets = packetise_section(0x100, &pmt_section);
    let events = feed_all(&mut monitor, &pmt_packets, ms(10), ms(1));
    assert!(!has_indicator(&events, Indicator::PmtError2));
}

// ── 1.6 PID_error ────────────────────────────────────────────────────────────

#[test]
fn pid_error_timeout() {
    let config = Config {
        pid_error_period: secs(1),
        ..Config::new(core::num::NonZeroUsize::MAX)
    };
    let mut monitor = ConformanceMonitor::with_config(config);

    let pat_section = build_pat_section(&[(1, 0x100)]);
    let pat_packets = packetise_section(PID_PAT, &pat_section);

    acquire_sync(&mut monitor);
    feed_all(&mut monitor, &pat_packets, ms(5), ms(1));

    let pmt_section = build_pmt_section(1, 0x1FFF, &[0x200]);
    let pmt_packets = packetise_section(0x100, &pmt_section);
    feed_all(&mut monitor, &pmt_packets, ms(10), ms(1));

    let pkt = make_ts_packet(0x300, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(2));
    assert!(has_indicator(events, Indicator::PidError));
}

#[test]
fn pid_compliant_no_error() {
    let config = Config {
        pid_error_period: secs(5),
        ..Config::new(core::num::NonZeroUsize::MAX)
    };
    let mut monitor = ConformanceMonitor::with_config(config);

    let pat_section = build_pat_section(&[(1, 0x100)]);
    let pat_packets = packetise_section(PID_PAT, &pat_section);

    acquire_sync(&mut monitor);
    feed_all(&mut monitor, &pat_packets, ms(5), ms(1));

    let pmt_section = build_pmt_section(1, 0x1FFF, &[0x200]);
    let pmt_packets = packetise_section(0x100, &pmt_section);
    feed_all(&mut monitor, &pmt_packets, ms(10), ms(1));

    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, ms(500));
    assert!(!has_indicator(events, Indicator::PidError));
}

// ── Presence-timeout emit-once semantics ─────────────────────────────────────

#[test]
fn pat_timeout_emits_once_not_per_packet() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let e1 = monitor.feed(&pkt, ms(600)).to_vec();
    let e2 = monitor.feed(&pkt, ms(700)).to_vec();
    let e3 = monitor.feed(&pkt, ms(800)).to_vec();

    assert_eq!(
        e1.iter()
            .filter(|e| e.indicator == Indicator::PatError2)
            .count(),
        1
    );
    assert!(!has_indicator(&e2, Indicator::PatError2));
    assert!(!has_indicator(&e3, Indicator::PatError2));
}

// ── Sync suppression: other indicators suppressed while not in sync ──────────

#[test]
fn other_indicators_suppressed_while_not_in_sync() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    let bad = [0u8; TS_PACKET_SIZE]; // sync byte = 0x00
    for i in 0u8..10 {
        let events = monitor.feed(&bad, ms(i as u64));
        for e in events {
            assert!(
                e.indicator == Indicator::SyncByteError || e.indicator == Indicator::TsSyncLoss,
                "unexpected indicator {:?} while not in sync",
                e.indicator,
            );
        }
    }
}

// ── Stats ────────────────────────────────────────────────────────────────────

#[test]
fn stats_track_packets_and_events() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    assert_eq!(monitor.stats().packets, 0);
    assert_eq!(monitor.stats().events, 0);

    let bad = [0u8; TS_PACKET_SIZE];
    monitor.feed(&bad, ms(0));
    assert_eq!(monitor.stats().packets, 1);
    assert!(monitor.stats().events >= 1);
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── Priority 2 tests ─────────────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

// ── 2.1 Transport_error ──────────────────────────────────────────────────────

#[test]
fn transport_error_trips_on_tei_set() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let pkt = make_ts_packet_with_tei(0x100, 5);
    let events = monitor.feed(&pkt, ms(5));
    assert!(has_indicator(events, Indicator::TransportError));
}

#[test]
fn transport_error_absent_on_tei_clear() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let pkt = make_ts_packet(0x100, 5, false, false, &[], &[]);
    let events = monitor.feed(&pkt, ms(5));
    assert!(!has_indicator(events, Indicator::TransportError));
}

// ── 2.2 CRC_error ────────────────────────────────────────────────────────────

#[test]
fn crc_error_trips_on_corrupted_pat() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Build a valid PAT section then corrupt a payload byte (not sync/header).
    let mut section = build_pat_section(&[(1, 0x100)]);
    // The section has: header (3) + extension (5) + entries + CRC (4).
    // Corrupt a byte in the entries area (well before the CRC).
    if section.len() > 12 {
        section[10] ^= 0xFF;
    }

    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(has_indicator(&events, Indicator::CrcError));
}

#[test]
fn crc_error_absent_on_valid_pat() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let section = build_pat_section(&[(1, 0x100)]);
    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::CrcError));
}

// ── 2.3a PCR_repetition_error ────────────────────────────────────────────────

#[test]
fn pcr_repetition_error_trips_on_large_gap() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let pcr_pid: u16 = 0x0200;
    // PCR base values are in 90kHz units; as_27mhz() = base * 300.
    // 1s = 90000 base units, 2s = 180000.
    let af1 = make_pcr_adaptation(90000, 0, false, true);
    let pkt1 = make_ts_packet(pcr_pid, 0, false, true, &af1, &[]);
    let af2 = make_pcr_adaptation(180000, 0, false, true);
    let pkt2 = make_ts_packet(pcr_pid, 1, false, true, &af2, &[]);

    monitor.feed(&pkt1, ms(0));
    // Second PCR at t=150ms — gap of 150ms exceeds 100ms default limit.
    let events = monitor.feed(&pkt2, ms(150));
    assert!(has_indicator(events, Indicator::PcrRepetitionError));
}

#[test]
fn pcr_repetition_error_absent_within_limit() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let pcr_pid: u16 = 0x0200;
    let af1 = make_pcr_adaptation(90000, 0, false, true);
    let pkt1 = make_ts_packet(pcr_pid, 0, false, true, &af1, &[]);
    let af2 = make_pcr_adaptation(180000, 0, false, true);
    let pkt2 = make_ts_packet(pcr_pid, 1, false, true, &af2, &[]);

    monitor.feed(&pkt1, ms(0));
    // Second PCR at t=50ms — gap of 50ms within 100ms limit.
    let events = monitor.feed(&pkt2, ms(50));
    assert!(!has_indicator(events, Indicator::PcrRepetitionError));
}

// ── 2.3b PCR_discontinuity_indicator_error ───────────────────────────────────

#[test]
fn pcr_discontinuity_error_trips_on_large_delta_without_indicator() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let pcr_pid: u16 = 0x0200;
    // First PCR (1s on 90kHz = base 90000, as_27mhz = 27000000).
    let af1 = make_pcr_adaptation(90000, 0, false, true);
    let pkt1 = make_ts_packet(pcr_pid, 0, false, true, &af1, &[]);
    // Second PCR (4s on 90kHz = base 360000, as_27mhz = 108000000).
    // Delta on 27MHz = 81000000 = 3000ms >> 100ms, no discontinuity.
    let af2 = make_pcr_adaptation(360000, 0, false, true);
    let pkt2 = make_ts_packet(pcr_pid, 1, false, true, &af2, &[]);

    monitor.feed(&pkt1, ms(0));
    let events = monitor.feed(&pkt2, ms(50));
    assert!(has_indicator(events, Indicator::PcrDiscontinuityError));
}

#[test]
fn pcr_discontinuity_error_suppressed_with_indicator() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let pcr_pid: u16 = 0x0200;
    // Same large PCR delta but WITH discontinuity_indicator set — legal.
    let af1 = make_pcr_adaptation(90000, 0, false, true);
    let pkt1 = make_ts_packet(pcr_pid, 0, false, true, &af1, &[]);
    let af2 = make_pcr_adaptation(360000, 0, true, true); // discontinuity
    let pkt2 = make_ts_packet(pcr_pid, 1, false, true, &af2, &[]);

    monitor.feed(&pkt1, ms(0));
    let events = monitor.feed(&pkt2, ms(50));
    assert!(!has_indicator(events, Indicator::PcrDiscontinuityError));
}

#[test]
fn pcr_discontinuity_error_absent_within_range() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    let pcr_pid: u16 = 0x0200;
    // PCR delta of 50ms: base diff = 4500 (90kHz), as_27mhz diff = 1350000.
    let af1 = make_pcr_adaptation(90000, 0, false, true);
    let pkt1 = make_ts_packet(pcr_pid, 0, false, true, &af1, &[]);
    let af2 = make_pcr_adaptation(90000 + 4500, 0, false, true);
    let pkt2 = make_ts_packet(pcr_pid, 1, false, true, &af2, &[]);

    monitor.feed(&pkt1, ms(0));
    let events = monitor.feed(&pkt2, ms(50));
    assert!(!has_indicator(events, Indicator::PcrDiscontinuityError));
}

// ── 2.5 PTS_error ────────────────────────────────────────────────────────────

#[test]
fn pts_error_trips_on_large_gap() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    let es_pid: u16 = 0x0200;
    setup_monitor_with_es(&mut monitor, es_pid);

    // First PES with PTS at t=20ms.
    let pes1 = make_pes_header_with_pts(0xE0, 10);
    let pkt1 = make_ts_packet(es_pid, 0, true, false, &[], &pes1);
    let events1 = monitor.feed(&pkt1, ms(20));
    // First PTS should not produce an error (arm only).
    assert!(!has_indicator(events1, Indicator::PtsError));

    // Second PES with PTS at t=800ms — gap of 780ms exceeds 700ms limit.
    let pes2 = make_pes_header_with_pts(0xE0, 10);
    let pkt2 = make_ts_packet(es_pid, 1, true, false, &[], &pes2);
    let events2 = monitor.feed(&pkt2, ms(800));
    assert!(has_indicator(events2, Indicator::PtsError));
}

#[test]
fn pts_error_absent_within_limit() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    let es_pid: u16 = 0x0200;
    setup_monitor_with_es(&mut monitor, es_pid);

    // First PES with PTS.
    let pes1 = make_pes_header_with_pts(0xE0, 10);
    let pkt1 = make_ts_packet(es_pid, 0, true, false, &[], &pes1);
    monitor.feed(&pkt1, ms(20));

    // Second PES with PTS at t=500ms — gap of 480ms within 700ms limit.
    let pes2 = make_pes_header_with_pts(0xE0, 10);
    let pkt2 = make_ts_packet(es_pid, 1, true, false, &[], &pes2);
    let events = monitor.feed(&pkt2, ms(500));
    assert!(!has_indicator(events, Indicator::PtsError));
}

#[test]
fn pts_error_not_armed_without_first_pts() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    let es_pid: u16 = 0x0200;
    setup_monitor_with_es(&mut monitor, es_pid);

    // Feed a PES packet WITHOUT PTS — should not arm the check.
    let pes_no_pts = make_pes_header_without_pts(0xE0, 10);
    let pkt1 = make_ts_packet(es_pid, 0, true, false, &[], &pes_no_pts);
    monitor.feed(&pkt1, ms(20));

    // Feed another PES WITH PTS at t=800ms — first PTS, so just arms.
    let pes2 = make_pes_header_with_pts(0xE0, 10);
    let pkt2 = make_ts_packet(es_pid, 1, true, false, &[], &pes2);
    let events = monitor.feed(&pkt2, ms(800));
    assert!(!has_indicator(events, Indicator::PtsError));
}

// ── 2.6 CAT_error ────────────────────────────────────────────────────────────

#[test]
fn cat_error_wrong_table_id_on_pid_cat() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Build a section with table_id 0x02 (PMT) on PID 0x0001 (CAT PID).
    // Take a PAT section and change the PID to CAT PID.
    let mut section = build_pat_section(&[(1, 0x100)]);
    section[0] = 0x02; // table_id = PMT (not CAT)

    let packets = packetise_section(PID_CAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(has_indicator(&events, Indicator::CatError));
}

#[test]
fn cat_error_scrambled_without_cat() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed a scrambled packet when no CAT has been seen.
    let pkt = make_ts_packet_with_scrambling(0x0100, 0, ScramblingControl::OddKey);
    let events = monitor.feed(&pkt, ms(10));
    assert!(has_indicator(events, Indicator::CatError));
}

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

#[test]
fn cat_error_absent_when_cat_seen_then_scrambled() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed a CRC-VALID CAT section on PID 0x0001 — this must mark the CAT as
    // seen (and must NOT itself raise a CRC error).
    let packets = packetise_section(PID_CAT, &build_valid_cat_section());
    let cat_events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(
        !has_indicator(&cat_events, Indicator::CrcError),
        "a CRC-valid CAT must not raise CRC_error"
    );
    assert!(
        !has_indicator(&cat_events, Indicator::CatError),
        "a valid CAT on PID 0x0001 must not raise CAT_error"
    );

    // Now a scrambled packet arrives — because a CAT has been seen, the
    // "scrambled packet but no CAT" condition (2.6) must NOT fire.
    let pkt = make_ts_packet_with_scrambling(0x0100, 0, ScramblingControl::OddKey);
    let events = monitor.feed(&pkt, ms(10));
    assert!(
        !has_indicator(events, Indicator::CatError),
        "CAT_error must not fire for a scrambled packet once a CAT has been seen"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── Priority 3 tests — SI_repetition_error (3.2) ────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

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

#[test]
fn si_repetition_sdt_trips_on_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed an SDT_actual section.
    let section = build_sdt_actual_section();
    let packets = packetise_section(PID_SDT_BAT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed a packet on another PID past the 2 s SDT interval.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(3));
    assert!(has_indicator(events, Indicator::SiRepetitionError));
    let si_events: Vec<_> = events
        .iter()
        .filter(|e| e.indicator == Indicator::SiRepetitionError)
        .collect();
    assert_eq!(si_events.len(), 1);
    assert_eq!(si_events[0].pid, Some(Pid::from_const(PID_SDT_BAT)));
    assert!(si_events[0].detail.contains("SDT_actual"));
}

#[test]
fn si_repetition_sdt_compliant_within_interval() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed an SDT_actual section.
    let section = build_sdt_actual_section();
    let packets = packetise_section(PID_SDT_BAT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed another SDT_actual within 2 s.
    let packets2 = packetise_section(PID_SDT_BAT, &section);
    let events = feed_all(&mut monitor, &packets2, ms(1000), ms(1));
    assert!(!has_indicator(&events, Indicator::SiRepetitionError));
}

// ── 3.2 TDT repetition ──────────────────────────────────────────────────────

#[test]
fn si_repetition_tdt_trips_on_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed a TDT section.
    let section = build_tdt_section();
    let packets = packetise_section(PID_TDT_TOT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed a packet past the 30 s TDT interval.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(35));
    assert!(has_indicator(events, Indicator::SiRepetitionError));
    let si_events: Vec<_> = events
        .iter()
        .filter(|e| e.indicator == Indicator::SiRepetitionError)
        .collect();
    assert_eq!(si_events.len(), 1);
    assert_eq!(si_events[0].pid, Some(Pid::from_const(PID_TDT_TOT)));
    assert!(si_events[0].detail.contains("TDT"));
}

#[test]
fn si_repetition_tdt_compliant_within_interval() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed a TDT section.
    let section = build_tdt_section();
    let packets = packetise_section(PID_TDT_TOT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed another TDT within 30 s.
    let packets2 = packetise_section(PID_TDT_TOT, &section);
    let events = feed_all(&mut monitor, &packets2, secs(20), ms(1));
    assert!(!has_indicator(&events, Indicator::SiRepetitionError));
}

// ── 3.2 NIT_actual repetition ────────────────────────────────────────────────

#[test]
fn si_repetition_nit_trips_on_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed a NIT_actual section.
    let section = build_nit_actual_section();
    let packets = packetise_section(PID_NIT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed a packet past the 10 s NIT interval.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(12));
    assert!(has_indicator(events, Indicator::SiRepetitionError));
    let si_events: Vec<_> = events
        .iter()
        .filter(|e| e.indicator == Indicator::SiRepetitionError)
        .collect();
    assert_eq!(si_events.len(), 1);
    assert_eq!(si_events[0].pid, Some(Pid::from_const(PID_NIT)));
    assert!(si_events[0].detail.contains("NIT_actual"));
}

#[test]
fn si_repetition_nit_compliant_within_interval() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed a NIT_actual section.
    let section = build_nit_actual_section();
    let packets = packetise_section(PID_NIT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed another NIT within 10 s.
    let packets2 = packetise_section(PID_NIT, &section);
    let events = feed_all(&mut monitor, &packets2, secs(5), ms(1));
    assert!(!has_indicator(&events, Indicator::SiRepetitionError));
}

// ── 3.2 EIT P/F actual repetition ───────────────────────────────────────────

#[test]
fn si_repetition_eit_pf_trips_on_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed an EIT P/F actual section.
    let section = build_eit_pf_actual_section();
    let packets = packetise_section(PID_EIT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed a packet past the 2 s EIT interval.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(3));
    assert!(has_indicator(events, Indicator::SiRepetitionError));
    let si_events: Vec<_> = events
        .iter()
        .filter(|e| e.indicator == Indicator::SiRepetitionError)
        .collect();
    assert_eq!(si_events.len(), 1);
    assert_eq!(si_events[0].pid, Some(Pid::from_const(PID_EIT)));
    assert!(si_events[0].detail.contains("EIT_P/F_actual"));
}

#[test]
fn si_repetition_eit_pf_compliant_within_interval() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed an EIT P/F actual section.
    let section = build_eit_pf_actual_section();
    let packets = packetise_section(PID_EIT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed another EIT within 2 s.
    let packets2 = packetise_section(PID_EIT, &section);
    let events = feed_all(&mut monitor, &packets2, secs(1), ms(1));
    assert!(!has_indicator(&events, Indicator::SiRepetitionError));
}

// ── 3.2 Lazy arming — absent table not flagged ───────────────────────────────

#[test]
fn si_repetition_not_armed_before_first_section() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed packets on unrelated PIDs well past all SI intervals.
    // No SI table has been seen, so no timer is armed.
    for i in 0..5u8 {
        let pkt = make_ts_packet(0x200, i, false, false, &[], &[]);
        let events = monitor.feed(&pkt, secs(60 + i as u64));
        assert!(
            !has_indicator(events, Indicator::SiRepetitionError),
            "SiRepetitionError should not fire before any SI section is seen"
        );
    }
}

// ── 3.2 Emit-once semantics ──────────────────────────────────────────────────

#[test]
fn si_repetition_emits_once_not_per_packet() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    acquire_sync(&mut monitor);

    // Feed an SDT_actual section.
    let section = build_sdt_actual_section();
    let packets = packetise_section(PID_SDT_BAT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed packets past the 2 s interval — only the FIRST should emit.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let e1 = monitor.feed(&pkt, secs(3)).to_vec();
    let e2 = monitor.feed(&pkt, secs(4)).to_vec();
    let e3 = monitor.feed(&pkt, secs(5)).to_vec();

    assert_eq!(
        e1.iter()
            .filter(|e| e.indicator == Indicator::SiRepetitionError)
            .count(),
        1
    );
    assert!(!has_indicator(&e2, Indicator::SiRepetitionError));
    assert!(!has_indicator(&e3, Indicator::SiRepetitionError));
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.1 NIT_error ────────────────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn nit_error_trips_on_wrong_table_id() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // A PMT (table_id 0x02) is not an allowed table_id on PID 0x0010.
    let mut section = build_nit_actual_section();
    section[0] = 0x02;

    let packets = packetise_section(PID_NIT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(has_indicator(&events, Indicator::NitError));
}

#[test]
fn nit_error_trips_on_actual_absence_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_nit_actual_section();
    let packets = packetise_section(PID_NIT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Past the 10 s NIT_actual repetition interval, with no further NIT.
    let pkt = make_ts_packet(0x0500, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(12));
    assert!(has_indicator(events, Indicator::NitError));
}

#[test]
fn nit_error_absent_on_compliant_stream() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_nit_actual_section();
    let packets = packetise_section(PID_NIT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::NitError));

    // A second NIT_actual well within the 10 s interval — no error either.
    let packets2 = packetise_section(PID_NIT, &section);
    let events2 = feed_all(&mut monitor, &packets2, secs(5), ms(1));
    assert!(!has_indicator(&events2, Indicator::NitError));
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.4 Unreferenced_PID ─────────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn unreferenced_pid_trips_after_persistence_threshold() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let stray_pid: u16 = 0x0500;
    let pkt1 = make_ts_packet(stray_pid, 0, false, false, &[], &[]);
    monitor.feed(&pkt1, ms(5));

    // No PAT/PMT ever references `stray_pid`. Past the 500 ms threshold, a
    // further sighting must trip Unreferenced_PID.
    let pkt2 = make_ts_packet(stray_pid, 1, false, false, &[], &[]);
    let events = monitor.feed(&pkt2, ms(600));
    let unref: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::UnreferencedPid
                && e.pid == Some(Pid::try_new(stray_pid).expect("pid fits the 13-bit field"))
        })
        .collect();
    assert_eq!(unref.len(), 1);
}

#[test]
fn unreferenced_pid_absent_within_persistence_threshold() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let stray_pid: u16 = 0x0500;
    let pkt1 = make_ts_packet(stray_pid, 0, false, false, &[], &[]);
    monitor.feed(&pkt1, ms(5));

    // Still within the 500 ms transition allowance — must not trip yet.
    let pkt2 = make_ts_packet(stray_pid, 1, false, false, &[], &[]);
    let events = monitor.feed(&pkt2, ms(200));
    let unref: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::UnreferencedPid
                && e.pid == Some(Pid::try_new(stray_pid).expect("pid fits the 13-bit field"))
        })
        .collect();
    assert!(unref.is_empty());
}

#[test]
fn unreferenced_pid_absent_when_referenced_by_pmt() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    let es_pid: u16 = 0x0500;
    setup_monitor_with_es(&mut monitor, es_pid);

    // The ES PID is now referenced by the PMT (before ever transmitting its
    // own packets). Even long after the 500 ms threshold, it must not trip.
    let pkt = make_ts_packet(es_pid, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(2));
    assert!(!has_indicator(events, Indicator::UnreferencedPid));
}

#[test]
fn unreferenced_pid_absent_for_well_known_si_pids() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // NOTE: `acquire_sync`'s own helper PID (0x0100) is itself a legitimate
    // Unreferenced_PID candidate here (no PAT/PMT ever references it in this
    // test) and correctly fires past the threshold — filter events down to
    // the PID under test so that unrelated noise doesn't fail the assertion.
    for &pid in &[PID_NIT, PID_SDT_BAT, PID_EIT, PID_RST, PID_TDT_TOT] {
        let pkt1 = make_ts_packet(pid, 0, false, false, &[], &[]);
        monitor.feed(&pkt1, ms(5));
        let pkt2 = make_ts_packet(pid, 1, false, false, &[], &[]);
        let events = monitor.feed(&pkt2, secs(2));
        let flagged = events.iter().any(|e| {
            e.indicator == Indicator::UnreferencedPid && e.pid == Some(Pid::from_wire_masked(pid))
        });
        assert!(
            !flagged,
            "well-known SI PID 0x{pid:04X} must never be flagged Unreferenced_PID"
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.5 SDT_error ────────────────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn sdt_error_trips_on_wrong_table_id() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut section = build_sdt_actual_section();
    section[0] = 0x02; // PMT table_id, not allowed on PID 0x0011.

    let packets = packetise_section(PID_SDT_BAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(has_indicator(&events, Indicator::SdtError));
}

#[test]
fn sdt_error_trips_on_actual_absence_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_sdt_actual_section();
    let packets = packetise_section(PID_SDT_BAT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    let pkt = make_ts_packet(0x0500, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(3));
    assert!(has_indicator(events, Indicator::SdtError));
}

#[test]
fn sdt_error_absent_on_compliant_stream() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_sdt_actual_section();
    let packets = packetise_section(PID_SDT_BAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::SdtError));

    let packets2 = packetise_section(PID_SDT_BAT, &section);
    let events2 = feed_all(&mut monitor, &packets2, ms(1000), ms(1));
    assert!(!has_indicator(&events2, Indicator::SdtError));
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.6 EIT_error ────────────────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn eit_error_trips_on_wrong_table_id() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut section = build_eit_pf_actual_section();
    section[0] = 0x02; // PMT table_id, not allowed on PID 0x0012.

    let packets = packetise_section(PID_EIT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(has_indicator(&events, Indicator::EitError));
}

#[test]
fn eit_error_schedule_table_id_is_allowed() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // 0x55 is within the EIT-schedule-actual range (0x50..=0x5F) — allowed.
    let mut section = build_eit_pf_actual_section();
    section[0] = 0x55;

    let packets = packetise_section(PID_EIT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::EitError));
}

#[test]
fn eit_error_trips_on_pf_actual_absence_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_eit_pf_actual_section();
    let packets = packetise_section(PID_EIT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    let pkt = make_ts_packet(0x0500, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(3));
    assert!(has_indicator(events, Indicator::EitError));
}

#[test]
fn eit_error_absent_on_compliant_stream() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_eit_pf_actual_section();
    let packets = packetise_section(PID_EIT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::EitError));

    let packets2 = packetise_section(PID_EIT, &section);
    let events2 = feed_all(&mut monitor, &packets2, secs(1), ms(1));
    assert!(!has_indicator(&events2, Indicator::EitError));
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.7 RST_error ────────────────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn rst_error_trips_on_wrong_table_id() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut section = build_rst_section();
    section[0] = 0x40; // NIT_actual table_id, not allowed on PID 0x0013.

    let packets = packetise_section(PID_RST, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(has_indicator(&events, Indicator::RstError));
}

#[test]
fn rst_error_absent_on_valid_rst() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_rst_section();
    let packets = packetise_section(PID_RST, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::RstError));
}

#[test]
fn rst_error_absent_on_stuffing_table_id() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut section = build_rst_section();
    section[0] = 0x72; // Stuffing/ST — explicitly allowed.

    let packets = packetise_section(PID_RST, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::RstError));
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.8 TDT_error ────────────────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn tdt_error_trips_on_wrong_table_id() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut section = build_tdt_section();
    section[0] = 0x02; // PMT table_id, not allowed on PID 0x0014.

    let packets = packetise_section(PID_TDT_TOT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(has_indicator(&events, Indicator::TdtError));
}

#[test]
fn tdt_error_trips_on_absence_timeout() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_tdt_section();
    let packets = packetise_section(PID_TDT_TOT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    let pkt = make_ts_packet(0x0500, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, secs(35));
    assert!(has_indicator(events, Indicator::TdtError));
}

#[test]
fn tdt_error_absent_on_compliant_stream() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_tdt_section();
    let packets = packetise_section(PID_TDT_TOT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events, Indicator::TdtError));

    let packets2 = packetise_section(PID_TDT_TOT, &section);
    let events2 = feed_all(&mut monitor, &packets2, secs(20), ms(1));
    assert!(!has_indicator(&events2, Indicator::TdtError));
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.3 Buffer_error (TBsys overflow) ────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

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

#[test]
fn buffer_error_trips_on_tbsys_overflow() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed a PAT section that is large enough to overflow TBsys when
    // packetized at rapid rate (minimal drain time between packets).
    let section = build_large_pat_section();
    let section_len = section.len();
    assert!(
        section_len > 512,
        "test precondition: section {section_len} bytes > TBsys 512 bytes"
    );

    // Packetize with minimal inter-packet timing (1 ms each → TBsys
    // drains only 125 bytes between packets at 125 KB/s).
    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(1), ms(1));
    assert!(
        has_indicator(&events, Indicator::BufferError),
        "TBsys overflow should fire for a >512 byte section with minimal drain"
    );
}

#[test]
fn buffer_error_absent_when_large_section_paced_realistically() {
    // Regression for issue #1035 (C-CONF-1): the section's total length
    // (>512 bytes) exceeds TBsys's capacity as a lump sum, but its bytes
    // arrive one TS packet (~184 bytes) at a time with enough spacing for
    // TBsys to drain between them (H.222.0 §2.4.2.3) — a receiver never
    // holds more than a couple of packets' worth in flight, so Buffer_error
    // must NOT fire. The pre-fix code fed the *whole* reassembled section's
    // length at the single instant it finished reassembling, which
    // overflowed regardless of how realistically the packets were paced.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_large_pat_section();
    let section_len = section.len();
    assert!(
        section_len > 512,
        "test precondition: section {section_len} bytes > TBsys 512 bytes as a lump sum"
    );

    let packets = packetise_section(PID_PAT, &section);
    // 2 ms/packet: TBsys drains 250 bytes between packets (125 000 bytes/s
    // leak rate), well ahead of each ~184-byte packet payload.
    let events = feed_all(&mut monitor, &packets, ms(1), ms(2));
    assert!(
        !has_indicator(&events, Indicator::BufferError),
        "a >512-byte section paced at realistic TS packet spacing must not overflow TBsys"
    );
}

/// #1035: a DVB SI section (EIT here, PID 0x0012) is not PSI, so its packets
/// never enter TBsys (H.222.0 §2.4.2.1). A real multiplex bursts EIT packets
/// back-to-back; the same >512-byte burst on the PAT PID overflows (the test
/// above), on EIT it must not. Real-capture counterpart:
/// `tests/it/tbsys_real_capture.rs`.
#[test]
fn buffer_error_absent_for_eit_burst_not_psi() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // table_id 0x4E long-form header, section_length 900, zero body; TBsys
    // accounting is per packet and does not depend on the CRC or content.
    let mut section = vec![0u8; 3 + 900];
    section[0] = 0x4E;
    section[1] = 0xB0 | 0x03;
    section[2] = 0x84;
    let packets = packetise_section(0x0012, &section);
    assert!(packets.len() >= 5, "precondition: a multi-packet burst");
    let events = feed_all(&mut monitor, &packets, ms(1), ms(1));
    assert!(
        !has_indicator(&events, Indicator::BufferError),
        "EIT is DVB SI, not PSI: it must not feed TBsys"
    );
}

/// #1035: one overflow episode raises one `Buffer_error`, not one per packet
/// while the buffer stays full (latched like 3.9/3.10).
#[test]
fn buffer_error_is_latched_per_overflow_episode() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_large_pat_section();
    let packets = packetise_section(PID_PAT, &section);
    assert!(
        packets.len() >= 5,
        "precondition: enough packets to overflow repeatedly"
    );
    let events = feed_all(&mut monitor, &packets, ms(1), ms(1));
    let n = events
        .iter()
        .filter(|e| e.indicator == Indicator::BufferError)
        .count();
    assert_eq!(n, 1, "one episode, one event; got {n}");

    // After TBsys drains empty a second, separate overflow is reported again.
    let events2 = feed_all(&mut monitor, &packets, ms(2000), Duration::from_micros(100));
    let n2 = events2
        .iter()
        .filter(|e| e.indicator == Indicator::BufferError)
        .count();
    assert_eq!(
        n2,
        1,
        "a new episode after a drain is reported once; got {n2}; {:?}",
        events2.iter().map(|e| e.indicator).collect::<Vec<_>>()
    );
}

#[test]
fn buffer_error_absent_on_small_sections() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // A normal PAT section (~16 bytes) should not overflow TBsys
    let section = build_pat_section(&[(0x0001, 0x0100)]);
    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(1), ms(1));
    assert!(
        !has_indicator(&events, Indicator::BufferError),
        "normal PAT section should not overflow TBsys"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.9 Empty_buffer_error ───────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn empty_buffer_error_trips_when_tbsys_never_empties_for_1s() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // TBsys drains at 125 000 bytes/s (1 Mbit/s). A single large section
    // (~900 bytes) drains in ~7.2 ms. To keep TBsys non-empty for >1 s
    // across the second empty-interval window (the first window always
    // passes because `empty_since_check` starts true from the initial
    // feed), we flood large PAT sections continuously: each 5 ms section
    // feeds ~900 bytes while only ~625 bytes drain between completions,
    // so occupancy never hits 0.
    //
    // Timeline: first `check_empty_interval` at ~1 s drains the initial
    // `empty_since_check = true` (no error). Second call at ~2 s finds
    // `empty_since_check = false` (buffer never emptied) → error.
    // TR 101 290 v1.4.1 Table 5.0c indicator 3.9.
    let section = build_large_pat_section();
    let section_packets = packetise_section(PID_PAT, &section);

    let section_interval_ms = 5u64;
    let mut events = Vec::new();
    // 450 sections ≈ 2250 ms, enough for two 1 s check windows.
    for section_idx in 0..450u64 {
        for (pkt_idx, pkt) in section_packets.iter().enumerate() {
            let t = Duration::from_millis(section_idx * section_interval_ms + pkt_idx as u64);
            let evts = monitor.feed(pkt, t);
            let evts_slice = evts.to_vec();
            if !evts_slice.is_empty() {
                events.extend(evts_slice);
            }
        }
    }

    assert!(
        has_indicator(&events, Indicator::EmptyBufferError),
        "EmptyBufferError should fire when TBsys never empties for >1 s"
    );
}

#[test]
fn empty_buffer_error_absent_when_buffer_empties_normally() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed a small PAT section — TBsys drains at 125 KB/s, so a 20-byte
    // section empties in ~0.16 ms. Any subsequent check within 1 s
    // will find the buffer was empty.
    let section = build_pat_section(&[(0x0001, 0x0100)]);
    let packets = packetise_section(PID_PAT, &section);
    let _events = feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Now advance 500 ms and feed another section — the buffer
    // was emptied well within 1 s.
    let packets2 = packetise_section(PID_PAT, &section);
    let events2 = feed_all(&mut monitor, &packets2, ms(600), ms(1));
    assert!(
        !has_indicator(&events2, Indicator::EmptyBufferError),
        "EmptyBufferError should not fire when buffer empties normally"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.10 Data_delay_error ───────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn data_delay_error_trips_when_data_lingers_over_1s() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // TBsys drains at 125 000 bytes/s. With continuous large-section
    // feeding at 5 ms per section, the buffer stays non-empty and
    // `first_byte_arrival` stays at the first section's completion
    // time (~5 ms). At t > 1.005 s, delay exceeds 1 s → error.
    // TR 101 290 v1.4.1 Table 5.0c indicator 3.10.
    let section = build_large_pat_section();
    let section_packets = packetise_section(PID_PAT, &section);

    let section_interval_ms = 5u64;
    let mut events = Vec::new();
    for section_idx in 0..250u64 {
        for (pkt_idx, pkt) in section_packets.iter().enumerate() {
            let t = Duration::from_millis(section_idx * section_interval_ms + pkt_idx as u64);
            let evts = monitor.feed(pkt, t);
            let evts_slice = evts.to_vec();
            if !evts_slice.is_empty() {
                events.extend(evts_slice);
            }
        }
    }

    assert!(
        has_indicator(&events, Indicator::DataDelayError),
        "DataDelayError should fire when data stays in TBsys for >1 s"
    );
}

#[test]
fn data_delay_error_absent_with_rapid_drain() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Normal PAT section: feeds TBsys, drains at 125 KB/s.
    // For a ~20-byte section, drain time ≈ 0.16 ms, well < 1 s.
    let section = build_pat_section(&[(0x0001, 0x0100)]);
    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(
        !has_indicator(&events, Indicator::DataDelayError),
        "no delay on normal section"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// New #736 indicators: min-gap, _other repetition, EIT P/F pairing
// ═══════════════════════════════════════════════════════════════════════════════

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

#[test]
fn si_min_gap_trips_when_same_section_number_too_close() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed an SDT_actual section at t=5ms
    let section = build_sdt_actual_section_numbered(0);
    let packets = packetise_section(PID_SDT_BAT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed the SAME section again only 5ms later (gap < 25ms)
    let packets2 = packetise_section(PID_SDT_BAT, &section);
    let events = feed_all(&mut monitor, &packets2, ms(10), ms(1));
    assert!(has_indicator(&events, Indicator::SiMinGapError));
}

#[test]
fn si_min_gap_absent_when_25ms_or_more() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed an SDT_actual section at t=5ms
    let section = build_sdt_actual_section_numbered(0);
    let packets = packetise_section(PID_SDT_BAT, &section);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed same section again 25ms later (exactly the threshold)
    let packets2 = packetise_section(PID_SDT_BAT, &section);
    let events = feed_all(&mut monitor, &packets2, ms(30), ms(1));
    assert!(!has_indicator(&events, Indicator::SiMinGapError));
}

#[test]
fn si_min_gap_trips_for_consecutive_sections_of_one_sub_table() {
    // W-CONF-3 (#1096): the old key included `section_number`, so sections
    // 0/1/2 of one sub-table sent 1 ms apart were never flagged. ETSI
    // TR 101 211 §4.4 measures the gap per sub-table
    // (pid + table_id + table_id_extension), "same or different
    // section_number", so consecutive section numbers less than 25 ms apart
    // must trip.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let sec0 = build_nit_actual_section_numbered(0);
    feed_all(
        &mut monitor,
        &packetise_section(PID_NIT, &sec0),
        ms(5),
        ms(1),
    );

    let sec1 = build_nit_actual_section_numbered(1);
    let events = feed_all(
        &mut monitor,
        &packetise_section(PID_NIT, &sec1),
        ms(6),
        ms(1),
    );

    assert!(
        has_indicator(&events, Indicator::SiMinGapError),
        "consecutive sections of one sub-table 1 ms apart must trip: {events:#?}"
    );
}

#[test]
fn si_min_gap_absent_for_same_section_number_of_different_sub_tables() {
    // W-CONF-3 (#1096): the old key omitted `table_id_extension` and included
    // `section_number`, so back-to-back section 0s of different EIT P/F
    // services (one sub-table per service_id) were conflated and falsely
    // flagged. A different `table_id_extension` is a different sub-table, so no
    // gap is measured between them.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let sec_a = build_eit_pf_actual_section_keyed(0, 0x0100, 1, 1);
    feed_all(
        &mut monitor,
        &packetise_section(PID_EIT, &sec_a),
        ms(5),
        ms(1),
    );

    let sec_b = build_eit_pf_actual_section_keyed(0, 0x0101, 1, 1);
    let events = feed_all(
        &mut monitor,
        &packetise_section(PID_EIT, &sec_b),
        ms(6),
        ms(1),
    );

    assert!(
        !has_indicator(&events, Indicator::SiMinGapError),
        "different sub-tables must not be gap-checked against each other: {events:#?}"
    );
}

// ── NIT_other / SDT_other / EIT_other repetition ──────────────────────────

#[test]
fn other_repetition_trips_on_interval_exceeded() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed SDT_other section_number=0 at t=5ms (first occurrence — arms but does not fire)
    let sec = build_sdt_other_section(0);
    let packets = packetise_section(PID_SDT_BAT, &sec);
    let events1 = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(!has_indicator(&events1, Indicator::SdtOtherError));

    // Feed same section at t=15s (interval 15s > 10s limit; second occurrence triggers check)
    let packets2 = packetise_section(PID_SDT_BAT, &sec);
    let events2 = feed_all(&mut monitor, &packets2, secs(15), ms(1));
    assert!(has_indicator(&events2, Indicator::SdtOtherError));
}

#[test]
fn other_repetition_silent_when_within_interval() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed NIT_other at t=5ms
    let sec = build_nit_other_section(0);
    let packets = packetise_section(PID_NIT, &sec);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Feed same section at t=5s (within 10s limit)
    let packets2 = packetise_section(PID_NIT, &sec);
    let events = feed_all(&mut monitor, &packets2, secs(5), ms(1));
    assert!(!has_indicator(&events, Indicator::NitOtherError));
}

#[test]
fn other_repetition_no_false_positive_if_table_absent() {
    // If a stream carries no NIT_other (0x41) at all, NitOtherError must NOT fire.
    // A legitimate non-_other stream should be clean.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed only NIT_actual sections — no _other ever seen.
    let sec = build_nit_actual_section_numbered(0);
    for i in 0..3 {
        let packets = packetise_section(PID_NIT, &sec);
        let events = feed_all(&mut monitor, &packets, secs(i as u64), ms(1));
        assert!(!has_indicator(&events, Indicator::NitOtherError));
    }
}

// ── EIT_PF_error (3.6.c) ──────────────────────────────────────────────────

#[test]
fn eit_pf_error_trips_when_only_section_0_present() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed only EIT P/F section 0 for service 0x42
    let sec0 = build_eit_pf_actual_section_keyed(0, 0x42, 1, 1);
    let packets = packetise_section(PID_EIT, &sec0);
    let mut all_events = feed_all(&mut monitor, &packets, ms(5), ms(1));

    // EitPfError fires only after > 2 s delay (EIT P/F repetition interval).
    // Advance time past 2 s so the timer triggers.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    all_events.extend(monitor.feed(&pkt, secs(3)).to_vec());
    assert!(
        has_indicator(&all_events, Indicator::EitPfError),
        "events: {all_events:#?}"
    );
}

#[test]
fn eit_pf_error_trips_when_only_section_1_present() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed only EIT P/F section 1 for service 0x99
    let sec1 = build_eit_pf_actual_section_keyed(1, 0x99, 1, 1);
    let packets = packetise_section(PID_EIT, &sec1);
    let mut all_events = feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Advance past 2 s interval.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    all_events.extend(monitor.feed(&pkt, secs(3)).to_vec());
    assert!(has_indicator(&all_events, Indicator::EitPfError));
}

#[test]
fn eit_pf_error_absent_when_both_sections_present() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed EIT P/F section 0 for service 1
    let sec0 = build_eit_pf_actual_section_keyed(0, 1, 1, 1);
    let packets0 = packetise_section(PID_EIT, &sec0);
    feed_all(&mut monitor, &packets0, ms(5), ms(1));

    // Feed EIT P/F section 1 for service 1 (same sub-table)
    let sec1 = build_eit_pf_actual_section_keyed(1, 1, 1, 1);
    let packets1 = packetise_section(PID_EIT, &sec1);
    feed_all(&mut monitor, &packets1, ms(10), ms(1));

    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    let events = monitor.feed(&pkt, ms(15));
    assert!(!has_indicator(events, Indicator::EitPfError));
}

#[test]
fn eit_pf_error_per_sub_table_not_global() {
    // Service 0x10 has only section 0 → error.
    // Service 0x20 has both sections → no error.
    // If the check were global, both services would look fine.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut all_events = Vec::new();

    // Section 0 for service 0x10 (incomplete — first_incomplete_at = t=5ms)
    let sec0_a = build_eit_pf_actual_section_keyed(0, 0x10, 1, 1);
    let p0_a = packetise_section(PID_EIT, &sec0_a);
    all_events.extend(feed_all(&mut monitor, &p0_a, ms(5), ms(1)));

    // Both sections for service 0x20 (complete — both arrive, error clears)
    let sec0_b = build_eit_pf_actual_section_keyed(0, 0x20, 1, 1);
    let p0_b = packetise_section(PID_EIT, &sec0_b);
    all_events.extend(feed_all(&mut monitor, &p0_b, ms(10), ms(1)));
    let sec1_b = build_eit_pf_actual_section_keyed(1, 0x20, 1, 1);
    let p1_b = packetise_section(PID_EIT, &sec1_b);
    all_events.extend(feed_all(&mut monitor, &p1_b, ms(15), ms(1)));

    // Advance past 2 s — only service 0x10 should fire EitPfError.
    let pkt = make_ts_packet(0x200, 0, false, false, &[], &[]);
    all_events.extend(monitor.feed(&pkt, secs(3)).to_vec());

    assert!(has_indicator(&all_events, Indicator::EitPfError));
    let pf_events: Vec<_> = all_events
        .iter()
        .filter(|e| e.indicator == Indicator::EitPfError)
        .collect();
    assert_eq!(
        pf_events.len(),
        1,
        "expected exactly 1 EitPfError (service 0x10 only), got {}: {pf_events:?}",
        pf_events.len()
    );
    assert!(pf_events[0].detail.contains("0x0010"));
}

#[test]
fn nit_other_on_eit_pid_no_error() {
    // EIT_other on PID 0x0010 is valid — NIT_other goes on PID_NIT.
    // Verify that EitOtherError fires on PID_EIT, not PID_NIT.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed EIT_other section on PID_EIT at t=5ms
    let sec = build_eit_other_section(0);
    let packets = packetise_section(PID_EIT, &sec);
    feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Second occurrence at t=15s (exceeds 10s limit)
    let packets2 = packetise_section(PID_EIT, &sec);
    let events = feed_all(&mut monitor, &packets2, secs(15), ms(1));
    assert!(has_indicator(&events, Indicator::EitOtherError));
}

// ── W-CONF-2 (#1096): referenced-PID sets are rebuilt per PAT/PMT version ────

#[test]
fn pmt_removed_by_new_pat_version_stops_firing_and_becomes_unreferenced() {
    // TR 101 290 Table 5.0a 1.5.a checks presence of table_id 0x02 sections on
    // each program_map_PID *referenced by the current PAT*. When a new PAT
    // version removes a programme, its old program_map_PID must stop firing
    // PMT_error_2, and because it is still on the wire it must instead be
    // classed 3.4 Unreferenced_PID. The tracking map previously only ever grew.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let removed_pmt_pid: u16 = 0x0400;
    let kept_pmt_pid: u16 = 0x0401;

    let pat_v0 = build_pat_section_versioned(&[(1, kept_pmt_pid), (2, removed_pmt_pid)], 0);
    feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat_v0),
        ms(5),
        ms(1),
    );
    for pmt_pid in [kept_pmt_pid, removed_pmt_pid] {
        let pmt = build_pmt_section(1, 0x1FFF, &[0x0500]);
        feed_all(
            &mut monitor,
            &packetise_section(pmt_pid, &pmt),
            ms(10),
            ms(1),
        );
    }

    // PAT version 1 references only `kept_pmt_pid`.
    let pat_v1 = build_pat_section_versioned(&[(1, kept_pmt_pid)], 1);
    feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat_v1),
        ms(20),
        ms(1),
    );

    // The removed PMT PID keeps transmitting, well past 1.5.a's interval.
    let mut events = Vec::new();
    for i in 0..4u64 {
        let pkt = make_ts_packet(removed_pmt_pid, i as u8, false, false, &[], &[0xAB]);
        events.extend(monitor.feed(&pkt, ms(600 + i * 200)).to_vec());
    }

    let stale_pmt_error: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::PmtError2
                && e.pid == Some(Pid::try_new(removed_pmt_pid).expect("pid fits the 13-bit field"))
        })
        .collect();
    assert!(
        stale_pmt_error.is_empty(),
        "a program_map_PID the current PAT no longer references must not fire \
         PMT_error_2: {events:#?}"
    );

    let unref: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::UnreferencedPid
                && e.pid == Some(Pid::try_new(removed_pmt_pid).expect("pid fits the 13-bit field"))
        })
        .collect();
    assert_eq!(
        unref.len(),
        1,
        "a still-transmitting PID that a new PAT version stopped referencing must \
         be classed Unreferenced_PID: {events:#?}"
    );
}

#[test]
fn es_pid_removed_by_new_pmt_version_stops_firing_and_becomes_unreferenced() {
    // Same for 1.6 (PID_error) / 3.4: a PMT version that drops an ES PID must
    // stop reporting it absent, and the still-present PID must be classed
    // Unreferenced_PID.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    let dropped_es_pid: u16 = 0x0501;
    let kept_es_pid: u16 = 0x0502;
    let pmt_pid: u16 = 0x0100;

    acquire_sync(&mut monitor);
    let pat = build_pat_section(&[(1, pmt_pid)]);
    feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat),
        ms(5),
        ms(1),
    );
    let pmt_v0 = build_pmt_section(1, kept_es_pid, &[kept_es_pid, dropped_es_pid]);
    feed_all(
        &mut monitor,
        &packetise_section(pmt_pid, &pmt_v0),
        ms(10),
        ms(1),
    );

    let pmt_v1 = build_pmt_section_versioned(1, kept_es_pid, &[kept_es_pid], 1);
    feed_all(
        &mut monitor,
        &packetise_section(pmt_pid, &pmt_v1),
        ms(20),
        ms(1),
    );

    // Past 3.4's 500 ms persistence threshold. The PID was first seen at
    // t=100ms, and the new PMT version stopped referencing it at t=20ms, so
    // from t=700ms onward it must be classed Unreferenced_PID.
    let mut events = Vec::new();
    {
        let pkt = make_ts_packet(dropped_es_pid, 0, false, false, &[], &[0xAB]);
        events.extend(monitor.feed(&pkt, ms(100)).to_vec());
    }
    for i in 0..4u64 {
        let pkt = make_ts_packet(dropped_es_pid, (i + 1) as u8, false, false, &[], &[0xAB]);
        events.extend(monitor.feed(&pkt, ms(600 + i * 100)).to_vec());
    }

    let stale_pid_error: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::PidError
                && e.pid == Some(Pid::try_new(dropped_es_pid).expect("pid fits the 13-bit field"))
        })
        .collect();
    assert!(
        stale_pid_error.is_empty(),
        "an ES PID the current PMT no longer references must not fire PID_error: \
         {events:#?}"
    );

    let unref: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::UnreferencedPid
                && e.pid == Some(Pid::try_new(dropped_es_pid).expect("pid fits the 13-bit field"))
        })
        .collect();
    assert_eq!(
        unref.len(),
        1,
        "a still-transmitting PID that a new PMT version stopped referencing must \
         be classed Unreferenced_PID: {events:#?}"
    );
}

// ── W-CONF-4 (#1096): caller clocks that do not start at zero ─────────────────

/// The caller clock `t` is any monotonic time: `Duration::UNIX_EPOCH.elapsed()`
/// (the obvious choice for an ingest service), a PCR-derived clock, or a
/// capture's `Timestamp` without an epoch subtraction — all of which start far
/// above zero. The presence timers (1.3.a/1.5.a/1.6), the SI repetition timer
/// (3.2) and the T-STD empty-interval/data-delay windows (3.9/3.10) must all
/// anchor to the first observed `t`, not to `Duration::ZERO`; otherwise the
/// very first in-sync packet looks like an unbounded absence and every
/// presence indicator fires immediately.
#[test]
fn epoch_based_caller_clock_anchors_all_timers() {
    // A UNIX-epoch-like clock base (~55 years of nanoseconds).
    const EPOCH_BASE_NS: u64 = 1_700_000_000_000_000_000;
    let clock = |ms_offset: u64| -> Duration {
        Duration::from_nanos(EPOCH_BASE_NS + ms_offset * 1_000_000)
    };

    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);

    // Acquire sync on the epoch-based clock (5 in-sync packets).
    for i in 0u8..5 {
        let pkt = make_ts_packet(0x100, i, false, false, &[], &[]);
        let events = monitor.feed(&pkt, clock(i as u64));
        assert!(
            !has_indicator(events, Indicator::PatError2)
                && !has_indicator(events, Indicator::TsSyncLoss),
            "sync acquisition on an epoch-based clock must be clean: {events:#?}"
        );
    }

    // A well-formed PAT + PMT on the same clock.
    let pat = build_pat_section(&[(1, 0x0100)]);
    let events = feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat),
        clock(5),
        ms(1),
    );
    assert!(
        !has_indicator(&events, Indicator::PatError2),
        "a valid PAT section at t≈epoch must not be 1.3.a presence-absent: {events:#?}"
    );

    let pmt = build_pmt_section(1, 0x0500, &[0x0500]);
    let events = feed_all(
        &mut monitor,
        &packetise_section(0x0100, &pmt),
        clock(10),
        ms(1),
    );
    assert!(
        !has_indicator(&events, Indicator::PmtError2),
        "a valid PMT section at t≈epoch must not be 1.5.a presence-absent: {events:#?}"
    );

    // 1.6: the referenced ES PID is continuously present — well inside the
    // 5 s absence period measured from *this* clock's own timeline.
    let es_pkt = make_ts_packet(
        0x0500,
        0,
        false,
        true,
        &make_pcr_adaptation(90_000, 0, false, false),
        &[0xAB],
    );
    let events = monitor.feed(&es_pkt, clock(15)).to_vec();
    assert!(
        !has_indicator(&events, Indicator::PidError),
        "a just-arrived referenced PID on an epoch-based clock must not be \
         reported absent (1.6): {events:#?}"
    );

    // 3.9/3.10: the first data delay check must also anchor to the clock, and
    // 3.2's SI timers were armed (not yet expired) by the sections above.
    assert!(
        !has_indicator(&events, Indicator::EmptyBufferError)
            && !has_indicator(&events, Indicator::DataDelayError)
            && !has_indicator(&events, Indicator::SiRepetitionError),
        "T-STD windows and SI repetition timers must anchor to the first \
         observed t, not Duration::ZERO: {events:#?}"
    );
}

#[test]
fn pcr_pid_that_keeps_sending_without_pcr_raises_repetition_error() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let pcr_pid: u16 = 0x0200;
    let af = make_pcr_adaptation(90_000, 0, false, false);
    monitor.feed(
        &make_ts_packet(pcr_pid, 0, false, true, &af, &[0xAB]),
        ms(0),
    );
    let mut silent = Vec::new();
    for i in 1..=5u8 {
        let pkt = make_ts_packet(pcr_pid, i, false, false, &[], &[0xAB]);
        silent.extend(monitor.feed(&pkt, ms(u64::from(i) * 50)).to_vec());
    }
    assert_eq!(
        silent
            .iter()
            .filter(|e| e.indicator == Indicator::PcrRepetitionError)
            .count(),
        1,
        "250 ms without a PCR on a PID that keeps sending: {silent:#?}"
    );
    let af = make_pcr_adaptation(90_000 + 22_500, 0, false, false);
    let events = monitor.feed(
        &make_ts_packet(pcr_pid, 6, false, true, &af, &[0xAB]),
        ms(300),
    );
    assert!(
        !has_indicator(events, Indicator::PcrRepetitionError),
        "the stretch already reported must not be reported again when the PCR returns: {events:#?}"
    );
}

#[test]
fn two_separate_pcr_gaps_raise_two_repetition_errors() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let pcr_pid: u16 = 0x0200;
    let af = make_pcr_adaptation(90_000, 0, false, false);
    monitor.feed(
        &make_ts_packet(pcr_pid, 0, false, true, &af, &[0xAB]),
        ms(0),
    );
    // gap 1
    let mut silent = Vec::new();
    for i in 1..=5u8 {
        let pkt = make_ts_packet(pcr_pid, i, false, false, &[], &[0xAB]);
        silent.extend(monitor.feed(&pkt, ms(u64::from(i) * 50)).to_vec());
    }
    // recovery PCR
    let af = make_pcr_adaptation(90_000 + 22_500, 0, false, false);
    monitor.feed(
        &make_ts_packet(pcr_pid, 6, false, true, &af, &[0xAB]),
        ms(300),
    );
    // normal PCRs for a while
    for i in 7..=9u8 {
        let af = make_pcr_adaptation(90_000 + u64::from(i - 6) * 22_500, 0, false, false);
        monitor.feed(
            &make_ts_packet(pcr_pid, i, false, true, &af, &[0xAB]),
            ms(300 + u64::from(i - 6) * 50),
        );
    }
    // gap 2
    let mut silent2 = Vec::new();
    for i in 10..=14u8 {
        let pkt = make_ts_packet(pcr_pid, i, false, false, &[], &[0xAB]);
        silent2.extend(
            monitor
                .feed(&pkt, ms(300 + 150 + u64::from(i - 10) * 50))
                .to_vec(),
        );
    }
    let total = silent
        .iter()
        .chain(silent2.iter())
        .filter(|e| e.indicator == Indicator::PcrRepetitionError)
        .count();
    // plus possible on-PCR? none. Also check any emitted during gap2 via monitor? count above.
    assert_eq!(
        total, 2,
        "two separate gaps must raise two 2.3a reports: {silent:#?} {silent2:#?}"
    );
}

#[test]
fn a_pcr_pid_that_stops_and_resumes_after_the_limit_raises_repetition_error() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let pcr_pid: u16 = 0x0200;
    let af = make_pcr_adaptation(90_000, 0, false, false);
    monitor.feed(
        &make_ts_packet(pcr_pid, 0, false, true, &af, &[0xAB]),
        ms(0),
    );
    let af = make_pcr_adaptation(90_000 + 22_500, 0, false, false);
    let events = monitor.feed(
        &make_ts_packet(pcr_pid, 1, false, true, &af, &[0xAB]),
        ms(400),
    );
    assert!(
        has_indicator(events, Indicator::PcrRepetitionError),
        "a PCR PID that goes silent and resumes after the limit must raise 2.3a: {events:#?}"
    );
}

#[test]
fn pts_check_ignores_stream_ids_without_an_optional_pes_header() {
    let es_pid: u16 = 0x0200;
    for stream_id in [0xBCu8, 0xBE, 0xBF, 0xF0, 0xF1, 0xF2, 0xF8, 0xFF] {
        let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
        setup_monitor_with_es(&mut monitor, es_pid);
        let pes = make_pes_header_with_pts(stream_id, 10);
        monitor.feed(&make_ts_packet(es_pid, 0, true, false, &[], &pes), ms(20));
        let events = monitor.feed(
            &make_ts_packet(es_pid, 1, true, false, &[], &pes),
            ms(1_000),
        );
        assert!(
            !has_indicator(events, Indicator::PtsError),
            "stream_id 0x{stream_id:02X} has no PTS to check: {events:#?}"
        );
    }
}

#[test]
fn eit_pf_pairing_state_is_bounded() {
    let mut monitor = ConformanceMonitor::with_config(Config {
        max_tracked_si_keys: core::num::NonZeroUsize::new(1_024).expect("non-zero"),
        ..Config::new(core::num::NonZeroUsize::MAX)
    });
    acquire_sync(&mut monitor);
    let distinct = 1_024u16 + 64;
    let mut pz = SectionPacketiser::new(Pid::from_const(PID_EIT));
    let mut t = 5u64;
    let mut pf_errors = 0;
    for service_id in 1..=distinct {
        let section = build_eit_pf_actual_section_keyed(0, service_id, 1, 1);
        for pkt in pz.packetise(&[&section[..]]) {
            pf_errors += monitor
                .feed(&pkt, ms(t))
                .iter()
                .filter(|e| e.indicator == Indicator::EitPfError)
                .count();
        }
        t += 30;
    }
    for i in 0..100u8 {
        let pkt = make_ts_packet(PID_NULL, i, false, false, &[], &[]);
        pf_errors += monitor
            .feed(&pkt, ms(t + 4_000 + u64::from(i) * 10))
            .iter()
            .filter(|e| e.indicator == Indicator::EitPfError)
            .count();
    }
    assert_eq!(
        pf_errors, 1_024,
        "only the first 1024 sub-tables are tracked; the rest cannot raise 3.6.c"
    );
}

#[test]
fn min_gap_timers_stay_at_the_caller_cap() {
    const CAP: usize = 64;
    let mut monitor = ConformanceMonitor::with_config(Config {
        max_tracked_si_keys: core::num::NonZeroUsize::new(CAP).expect("non-zero"),
        ..Config::new(core::num::NonZeroUsize::MAX)
    });
    acquire_sync(&mut monitor);
    let mut pz = SectionPacketiser::new(Pid::from_const(PID_EIT));
    let mut t = 5u64;
    for service_id in 1..=2_000u16 {
        let section = build_eit_pf_actual_section_keyed(0, service_id, 1, 1);
        for pkt in pz.packetise(&[&section[..]]) {
            monitor.feed(&pkt, ms(t));
        }
        t += 30;
    }
    assert_eq!(monitor.min_gap_timers.len(), CAP);
    assert_eq!(monitor.eit_pf_pairs.len(), CAP);
}

// ── Scenario rig: whole-monitor behaviour over packetised sections ────────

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

#[test]
fn crc_corrupt_pat_must_not_start_tracking_a_bogus_pmt_pid() {
    let mut rig = Rig::new();
    let mut pz = SectionPacketiser::new(Pid::from_const(0));
    rig_send(&mut rig, &mut pz, &rig_pat_bytes(&[(1, 0x100)]), 10);
    let mut bad = rig_pat_bytes(&[(1, 0x200)]);
    corrupt_crc(&mut bad);
    rig_send(&mut rig, &mut pz, &bad, 100);
    rig.idle_until(1_000);
    let bogus: Vec<_> = rig
        .events
        .iter()
        .filter(|e| e.indicator == Indicator::PmtError2 && e.pid == Some(Pid::from_const(0x200)))
        .collect();
    assert!(
        bogus.is_empty(),
        "PMT_error_2 raised for PID 0x200, which no CRC-valid PAT ever referenced: {bogus:?}"
    );
}

#[test]
fn crc_corrupt_nit_actual_must_not_satisfy_si_repetition() {
    let mut rig = Rig::new();
    let mut pz = SectionPacketiser::new(Pid::from_const(0x10));
    rig_send(&mut rig, &mut pz, &rig_nit_bytes(NitKind::Actual, 0), 10);
    let mut bad = rig_nit_bytes(NitKind::Actual, 0);
    corrupt_crc(&mut bad);
    for k in 1..=13u64 {
        rig.idle_until(k * 1_000 - 100);
        rig_send(&mut rig, &mut pz, &bad, k * 1_000);
    }
    assert!(rig.count(Indicator::CrcError) >= 13);
    assert_eq!(
        rig.count(Indicator::SiRepetitionError),
        1,
        "no CRC-valid NIT_actual for 13 s (limit 10 s): 3.2 must fire"
    );
}

#[test]
fn crc_corrupt_eit_pf_must_not_create_a_phantom_sub_table() {
    let mut rig = Rig::new();
    let mut pz = SectionPacketiser::new(Pid::from_const(0x12));
    rig_send(&mut rig, &mut pz, &rig_eit_pf_bytes(0, 1), 10);
    rig_send(&mut rig, &mut pz, &rig_eit_pf_bytes(1, 1), 20);
    let mut bad = rig_eit_pf_bytes(0, 99);
    corrupt_crc(&mut bad);
    rig_send(&mut rig, &mut pz, &bad, 100);
    rig.idle_until(4_000);
    assert_eq!(rig.count(Indicator::CrcError), 1);
    assert_eq!(
        rig.count(Indicator::EitPfError),
        0,
        "EIT_PF_error for service 99 that only exists in a CRC-failed section: {:?}",
        rig.events
            .iter()
            .filter(|e| e.indicator == Indicator::EitPfError)
            .collect::<Vec<_>>()
    );
}

#[test]
fn nit_other_repetition_is_reported_again_after_the_table_recovers() {
    let mut rig = Rig::new();
    let mut pz = SectionPacketiser::new(Pid::from_const(0x10));
    let s = rig_nit_bytes(NitKind::Other, 0);
    for t in [0u64, 1_000, 20_000, 21_000, 22_000, 45_000] {
        rig_send(&mut rig, &mut pz, &s, t);
    }
    assert_eq!(
        rig.count(Indicator::NitOtherError),
        2,
        "gaps of 19 s and 23 s against a 10 s limit are two separate failures"
    );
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

#[test]
fn pcr_step_of_100_5_ms_is_outside_the_0_to_100_ms_range() {
    let mut rig = Rig::new();
    let t0 = broadcast_common::clock33::PCR_HZ * 10;
    rig.feed(&pcr_only_packet(0x100, 0, t0), 20);
    rig.feed(&pcr_only_packet(0x100, 0, t0 + 2_713_500), 40);
    assert_eq!(
        rig.count(Indicator::PcrDiscontinuityError),
        1,
        "PCR advanced 100.5 ms with discontinuity_indicator=0"
    );
}

#[test]
fn legal_duplicate_continuation_packet_must_not_corrupt_the_section() {
    let programs: Vec<(u16, u16)> = (0..100u16).map(|i| (i + 1, 0x100 + i)).collect();
    let section = rig_pat_bytes(&programs);
    let mut pz = SectionPacketiser::new(Pid::from_const(0));
    let pkts = pz.packetise(&[&section[..]]);
    assert_eq!(pkts.len(), 3);
    let mut rig = Rig::new();
    rig.feed(&pkts[0], 10);
    rig.feed(&pkts[1], 11);
    rig.feed(&pkts[1], 12);
    rig.feed(&pkts[2], 13);
    assert_eq!(
        rig.count(Indicator::ContinuityCountError),
        0,
        "a single byte-identical repeat is a legal duplicate (H.222.0 2.4.3.3)"
    );
    assert_eq!(
        rig.count(Indicator::CrcError),
        0,
        "the PAT carried by the three packets is intact; the duplicate must not be appended into the section"
    );
}

#[test]
fn eit_following_section_vanishing_after_both_were_seen_is_detected() {
    let mut rig = Rig::new();
    let mut pz = SectionPacketiser::new(Pid::from_const(0x12));
    rig_send(&mut rig, &mut pz, &rig_eit_pf_bytes(0, 1), 10);
    rig_send(&mut rig, &mut pz, &rig_eit_pf_bytes(1, 1), 20);
    let mut t = 500u64;
    while t <= 8_000 {
        rig.idle_until(t - 10);
        rig_send(&mut rig, &mut pz, &rig_eit_pf_bytes(0, 1), t);
        t += 500;
    }
    let pf_related = rig.count(Indicator::EitPfError) + rig.count(Indicator::EitError);
    assert!(
        pf_related >= 1,
        "section '1' (following) of the P/F sub-table absent for 8 s (limit 2 s) while section '0' keeps arriving: no 3.6.a/3.6.c indication was raised"
    );
}

/// `indicator_counts()` is the accounting the live monitors publish: it must
/// agree with the events actually raised, carry the indicator's own priority
/// tier and clause label, and stay monotonic as more events arrive.
#[test]
fn indicator_counts_agree_with_the_events_raised() {
    let mut rig = Rig::new();
    let mut pz = SectionPacketiser::new(Pid::from_const(0x10));
    let s = rig_nit_bytes(NitKind::Other, 0);
    for t in [0u64, 1_000, 20_000, 21_000, 22_000, 45_000] {
        rig_send(&mut rig, &mut pz, &s, t);
    }

    let counts = rig.m.indicator_counts();
    let total: u64 = counts.iter().map(|c| c.count).sum();
    assert_eq!(
        total,
        u64::try_from(rig.events.len()).expect("event count fits u64"),
        "every raised event is accounted for exactly once"
    );
    let nit_other = counts
        .iter()
        .find(|c| c.indicator == Indicator::NitOtherError.name())
        .expect("NIT_other_error was raised and must be counted");
    assert_eq!(nit_other.count, rig.count(Indicator::NitOtherError) as u64);
    assert_eq!(
        nit_other.priority,
        Indicator::NitOtherError.priority().name()
    );
    assert_eq!(nit_other.clause, Indicator::NitOtherError.clause());
}

/// `declares_pcr_pid` must follow the PMT's own `PCR_PID` for each
/// PAT-referenced program: a PCR PID a PMT declares is reported, one it does
/// not is not, a later PMT version that moves the PCR PID stops reporting the
/// old one, and a program dropped from the PAT stops reporting its PCR PID
/// altogether.
#[test]
fn declares_pcr_pid_follows_the_pmt_and_the_pat() {
    let mut rig = Rig::new();
    let mut pat_pz = SectionPacketiser::new(Pid::from_const(0));
    rig_send(&mut rig, &mut pat_pz, &rig_pat_bytes(&[(1, 0x100)]), 10);
    let mut pmt_pz = SectionPacketiser::new(Pid::from_const(0x100));
    rig_send(
        &mut rig,
        &mut pmt_pz,
        &build_pmt_section(1, 0x200, &[0x201]),
        20,
    );

    assert!(rig.m.declares_pcr_pid(Pid::from_const(0x200)));
    assert!(!rig.m.declares_pcr_pid(Pid::from_const(0x201)));

    rig_send(
        &mut rig,
        &mut pmt_pz,
        &build_pmt_section_versioned(1, 0x300, &[0x201], 1),
        40,
    );
    assert!(
        !rig.m.declares_pcr_pid(Pid::from_const(0x200)),
        "the previous PMT version's PCR PID must stop being declared"
    );
    assert!(rig.m.declares_pcr_pid(Pid::from_const(0x300)));

    rig_send(&mut rig, &mut pat_pz, &rig_pat_bytes(&[(2, 0x400)]), 60);
    assert!(
        !rig.m.declares_pcr_pid(Pid::from_const(0x300)),
        "a program dropped from the PAT must not keep declaring a PCR PID"
    );
}

// ── 3.9 Empty_buffer_error on per-PID TBn (TR 101 290 Table 5.0c) ───────────

/// Build a payload-free 188-byte packet on `pid` (adaptation-field only), so
/// only the per-PID TBn model sees it: the SI/TBsys path needs payload.
fn tbn_packet(pid: u16, cc: u8) -> [u8; TS_PACKET_SIZE] {
    let af = [0u8; 183];
    make_ts_packet(pid, cc, false, true, &af, &[])
}

/// #3483: TBn is created on a PID's first packet, after the model was
/// anchored at the first in-sync packet, so its empty-interval window must be
/// armed where the buffer is created. A low leak estimate (idle warm-up)
/// followed by a flow faster than that estimate leaves TBn occupied across
/// a full one-second window: indicator 3.9 fires exactly once and latches.
#[test]
fn empty_buffer_error_trips_once_for_tbn_that_never_empties() {
    let pid: u16 = 0x0200;
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..10u64 {
        events.extend(monitor.feed(&tbn_packet(pid, cc), ms(10 + i)).to_vec());
        cc = cc.wrapping_add(1);
    }
    for i in 0..2_000u64 {
        let t = ms(2_000) + Duration::from_micros(i * 1_000);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }

    let counted: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::EmptyBufferError && e.pid == Some(Pid::from_wire_masked(pid))
        })
        .collect();
    assert_eq!(
        counted.len(),
        1,
        "TBn 0x{pid:04X} never emptied across a window; expected one 3.9: {counted:#?}"
    );
    assert!(
        counted[0]
            .detail
            .contains("TBn not empty in the last 1 s on PID 0x0200"),
        "detail: {}",
        counted[0].detail
    );
    assert!(
        counted[0].at >= ms(2_000),
        "the first window (0.01 s..1.01 s) was clean; the failure is the second: {}",
        counted[0].at.as_millis()
    );

    let mut later = Vec::new();
    for i in 0..3_000u64 {
        let t = ms(4_000) + Duration::from_micros(i * 1_000);
        later.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }
    assert!(
        !has_indicator(&later, Indicator::EmptyBufferError),
        "3.9 on TBn is latched per PID; later windows must stay quiet: {later:#?}"
    );
}

/// #3483: a clean constant-bitrate flow empties TBn between packets, so no
/// per-PID 3.9 may be raised across three windows.
#[test]
fn empty_buffer_error_absent_for_tbn_cbr_that_empties() {
    let pid: u16 = 0x0201;
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..3_000u64 {
        let t = ms(10) + Duration::from_micros(i * 1_000);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }

    let flagged: Vec<_> = events
        .iter()
        .filter(|e| {
            e.pid == Some(Pid::from_wire_masked(pid))
                && matches!(
                    e.indicator,
                    Indicator::EmptyBufferError | Indicator::DataDelayError
                )
        })
        .collect();
    assert!(
        flagged.is_empty(),
        "a 1.5 Mbit/s CBR flow drains TBn between packets: {flagged:#?}"
    );
}

// ── 3.10 Data_delay_error on per-PID TBn (TR 101 290 Table 5.0c) ───────────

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

/// TR 101 290 v1.4.1 Table 5.0c indicators 3.9/3.10: a clean constant-bitrate
/// flow must drain TBn between packets, at a modest and at a high rate, so
/// neither the empty-interval nor the data-delay check fires. A broken byte
/// accumulation or bitrate formula collapses the leak estimate to its floor
/// and keeps a 1.5 Mbit/s (188 000 B/s) flow buffered.
#[test]
fn tbn_clean_cbr_flows_raise_no_buffer_errors() {
    for (step_us, label) in [(1_000u64, "1.5 Mbit/s"), (100u64, "15 Mbit/s")] {
        let pid: u16 = 0x0204;
        let events = tbn_cbr_events(pid, step_us, 3_000 * (1_000 / step_us));
        let flagged: Vec<_> = events
            .iter()
            .filter(|e| {
                e.pid == Some(Pid::from_wire_masked(pid))
                    && matches!(
                        e.indicator,
                        Indicator::EmptyBufferError
                            | Indicator::DataDelayError
                            | Indicator::BufferError
                    )
            })
            .collect();
        assert!(
            flagged.is_empty(),
            "{label} CBR over 3 s must keep TBn draining: {flagged:#?}"
        );
    }
}

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.10: a burst that outruns the leak
/// estimate (which sits on the 125 kB/s floor after a slow warm-up) keeps the
/// first byte queued for over one second. The error is latched: exactly one.
#[test]
fn tbn_data_delay_trips_once_for_a_burst_after_a_low_leak_estimate() {
    let pid: u16 = 0x0202;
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

    let delay: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::DataDelayError && e.pid == Some(Pid::from_wire_masked(pid))
        })
        .collect();
    assert_eq!(delay.len(), 1, "one burst, one latched 3.10: {delay:#?}");
    assert!(
        delay[0]
            .detail
            .contains("TBn data delay exceeds 1 s on PID 0x0202"),
        "detail: {}",
        delay[0].detail
    );
}

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.10 is a strict limit: data still
/// queued exactly 1.000 s after the first byte is clean; at 1.001 s it trips.
#[test]
fn tbn_data_delay_does_not_fire_at_exactly_one_second() {
    let pid: u16 = 0x0203;
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..10u64 {
        let t = ms(10 + i);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }
    let mut at_deadline = Vec::new();
    for i in 0..=1_010u64 {
        let t = ms(2_000) + Duration::from_micros(i * 1_000);
        let raised = monitor.feed(&tbn_packet(pid, cc), t);
        if i == 1_000 {
            at_deadline = raised.to_vec();
        }
        events.extend(raised.to_vec());
        cc = cc.wrapping_add(1);
    }

    assert!(
        !has_indicator(&at_deadline, Indicator::DataDelayError),
        "a delay of exactly 1.000 s is not more than 1 s: {at_deadline:#?}"
    );
    let delay: Vec<_> = events
        .iter()
        .filter(|e| e.indicator == Indicator::DataDelayError)
        .collect();
    assert_eq!(
        delay.len(),
        1,
        "the first packet after the limit (2000 + 1010 ms) raises 3.10 once: {delay:#?}"
    );
    assert_eq!(
        delay[0].at,
        ms(3_001),
        "the first packet after 1.000 s (2000 + 1001 ms) is where the strict limit trips"
    );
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

/// TR 101 290 v1.4.1 Table 5.0c builds per-PID TBn only for elementary-stream
/// PIDs: PAT/CAT/NIT/SDT/EIT/RST/TDT-TOT are modelled by TBsys, and the null
/// PID carries no stream. A burst that would trip 3.10 on an ES PID must stay
/// silent on each excluded PID.
#[test]
fn tbn_is_created_only_for_non_si_non_null_pids() {
    for pid in [
        0x0000u16, 0x0001, 0x0010, 0x0011, 0x0012, 0x0013, 0x0014, 0x1FFF,
    ] {
        let events = tbn_burst_events(pid);
        let flagged: Vec<_> = events
            .iter()
            .filter(|e| {
                e.pid == Some(Pid::from_wire_masked(pid))
                    && matches!(
                        e.indicator,
                        Indicator::DataDelayError | Indicator::EmptyBufferError
                    )
            })
            .collect();
        assert!(
            flagged.is_empty(),
            "PID 0x{pid:04X} must not own a TBn: {flagged:#?}"
        );
    }

    let es_pid: u16 = 0x0200;
    let events = tbn_burst_events(es_pid);
    let delay: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::DataDelayError && e.pid == Some(Pid::from_wire_masked(es_pid))
        })
        .collect();
    assert_eq!(
        delay.len(),
        1,
        "ES PID 0x0200 owns a TBn: the same burst must raise exactly one 3.10: {delay:#?}"
    );
}

// ── 3.9 empty-interval window semantics ─────────────────────────────────────

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.9 is a per-window verdict: TBsys
/// that empties between every section is clean across several windows. The
/// old clean test stopped at 0.6 s, before any window was evaluated.
#[test]
fn tbsys_empty_interval_absent_over_two_windows_of_repeated_pat() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_pat_section(&[(1, 0x0100)]);
    let mut all = Vec::new();
    let mut t = 5u64;
    while t <= 3_505 {
        let packets = packetise_section(PID_PAT, &section);
        all.extend(feed_all(&mut monitor, &packets, ms(t), ms(1)));
        t += 200;
    }
    assert!(
        !has_indicator(&all, Indicator::EmptyBufferError),
        "TBsys empties between every PAT: 3.9 must stay silent across 3.5 s: {all:#?}"
    );
}

/// `StdBuffer`'s empty-interval verdict is only raised for a window in which
/// the buffer never emptied, and only once the deadline has passed (equality
/// still belongs to the window).
#[test]
fn std_buffer_empty_interval_needs_a_non_empty_window_past_its_deadline() {
    let mut buf = crate::tstd::StdBuffer::new(512, 125_000, Duration::ZERO);
    buf.arm_empty_interval(Duration::ZERO);
    assert!(
        !buf.feed(100, Duration::ZERO),
        "precondition: 100 bytes fit"
    );

    assert!(
        !buf.check_empty_interval(ms(999)),
        "no window is evaluated before its deadline"
    );
    assert!(
        !buf.check_empty_interval(ms(1_000)),
        "the first window saw the buffer empty after its initial feed"
    );
    assert!(
        buf.check_empty_interval(ms(2_000)),
        "the second window never saw the buffer empty"
    );
    assert!(
        !buf.check_empty_interval(ms(2_999)),
        "the next window is not due before 3.000 s"
    );
}

// ── Overflow-safe drain over an epoch-based or long-idle clock ──────────────

/// A caller clock may jump by years (an epoch-base switch, a capture's
/// timestamps). Draining an occupied buffer across such a gap must clamp to
/// the occupancy instead of multiplying into a `u64` overflow.
#[test]
fn occupied_buffer_drains_across_a_multi_year_gap() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let payload = [0xABu8; 184];
    monitor.feed(
        &make_ts_packet(0x0001, 0, true, false, &[], &payload),
        secs(1),
    );
    monitor.feed(
        &make_ts_packet(0x0001, 1, true, false, &[], &payload),
        secs(1_700_000_000),
    );
    assert_eq!(
        monitor.stats().packets,
        7,
        "five sync packets plus the two CAT packets"
    );
}

/// The clamp must reach zero occupancy even when the buffer was pushed above
/// its capacity (occupancy is tracked, not truncated, so the overflow
/// arithmetic is real).
#[test]
fn std_buffer_clamps_an_oversized_occupancy_across_a_multi_year_gap() {
    let mut buf = crate::tstd::StdBuffer::new(512, 125_000, Duration::ZERO);
    assert!(buf.feed(2_000, Duration::ZERO), "precondition: overflow");
    buf.drain_to(Duration::from_secs(5 * 365 * 24 * 3_600));
    assert_eq!(buf.occupancy(), 0, "a five-year gap drains everything");
}

// ── TBsys capacity and data-delay exact boundaries ─────────────────────────

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.10 on TBsys is strict: data
/// queued exactly 1.000 s after the first byte is clean, 1.001 s trips.
#[test]
fn tbsys_data_delay_trips_only_past_exactly_one_second() {
    let config = Config {
        sync_acquire_packets: 1,
        ..Config::new(core::num::NonZeroUsize::MAX)
    };
    let mut monitor = ConformanceMonitor::with_config(config);

    let payload = [0xABu8; 184];
    let mut at_deadline = Vec::new();
    for ms_offset in 0..=1_001u64 {
        let pkt = make_ts_packet(
            0x0010,
            (ms_offset & 0x0F) as u8,
            false,
            false,
            &[],
            &payload,
        );
        let events = monitor.feed(&pkt, ms(ms_offset));
        if ms_offset == 1_000 {
            at_deadline = events.to_vec();
        }
        if ms_offset == 1_001 {
            assert!(
                has_indicator(events, Indicator::DataDelayError),
                "1.001 s of queued TBsys data is over the strict 1 s limit: {events:#?}"
            );
        }
    }
    assert!(
        !has_indicator(&at_deadline, Indicator::DataDelayError),
        "a delay of exactly 1.000 s is clean: {at_deadline:#?}"
    );
}

/// TBsys capacity is strict: 512 bytes exactly fits; 513 overflows.
#[test]
fn std_buffer_overflow_is_strict_above_capacity() {
    let mut buf = crate::tstd::StdBuffer::new(512, 125_000, Duration::ZERO);
    assert!(!buf.feed(328, Duration::ZERO), "precondition: 328 fits");
    assert!(
        !buf.would_overflow(184, Duration::ZERO),
        "exactly 512 bytes is full, not overflowed"
    );
    assert!(
        buf.would_overflow(185, Duration::ZERO),
        "513 bytes exceeds the 512-byte capacity"
    );
}

/// H.222.0 §2.4.2.1: CAT (PID 0x0001) and NIT (PID 0x0010) are PSI, so their
/// payload bytes enter TBsys and can overflow it; the DVB SI PIDs do not.
#[test]
fn tbsys_is_fed_by_cat_and_nit_payloads() {
    for (pid, label) in [(0x0010u16, "NIT"), (0x0001, "CAT")] {
        let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
        acquire_sync(&mut monitor);

        let payload = [0xABu8; 184];
        let mut events = Vec::new();
        for i in 0..6u8 {
            let pkt = make_ts_packet(pid, i, i == 0, false, &[], &payload);
            events.extend(monitor.feed(&pkt, ms(10)).to_vec());
        }

        let overflow: Vec<_> = events
            .iter()
            .filter(|e| {
                e.indicator == Indicator::BufferError && e.pid == Some(Pid::from_wire_masked(pid))
            })
            .collect();
        assert_eq!(
            overflow.len(),
            1,
            "{label} payloads must feed TBsys: {events:#?}"
        );
        assert!(
            overflow[0].detail.starts_with("TBsys overflow"),
            "detail: {}",
            overflow[0].detail
        );
    }
}

// ── Presence timers ignore wrong-table_id sections ─────────────────────────

/// TR 101 290 v1.4.1 Table 5.0a 1.3.a/1.5.a count *sections of the monitored
/// table*. A stream repeating a CRC-valid section with the wrong table_id
/// every 200 ms never supplies that table, so both presence timeouts must
/// still fire; a refreshing timer would stay silent forever.
#[test]
fn wrong_table_id_sections_do_not_refresh_pat_or_pmt_presence() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut pat = build_pat_section(&[(1, 0x0100)]);
    pat[0] = 0x03;
    refresh_crc(&mut pat);
    let mut pat_presence = None;
    let mut t = 5u64;
    while t <= 1_400 {
        let packets = packetise_section(PID_PAT, &pat);
        for e in feed_all(&mut monitor, &packets, ms(t), ms(1)) {
            if e.indicator == Indicator::PatError2 && e.detail.starts_with("no PAT section within")
            {
                pat_presence = Some(e.at);
            }
        }
        t += 200;
    }
    let pat_presence = pat_presence.expect("1.3.a presence timeout must fire");
    assert!(
        pat_presence <= ms(605),
        "the first packet past 500 ms from the anchor trips 1.3.a: {}",
        pat_presence.as_millis()
    );

    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);
    let good_pat = build_pat_section(&[(1, 0x0100)]);
    feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &good_pat),
        ms(5),
        ms(1),
    );

    let mut pmt = build_pmt_section(1, 0x1FFF, &[0x0200]);
    pmt[0] = 0x03;
    refresh_crc(&mut pmt);
    let mut pmt_presence = None;
    let mut t = 10u64;
    while t <= 1_400 {
        let packets = packetise_section(0x0100, &pmt);
        for e in feed_all(&mut monitor, &packets, ms(t), ms(1)) {
            if e.indicator == Indicator::PmtError2
                && e.detail.starts_with("no PMT section on program_map_PID")
            {
                pmt_presence = Some(e.at);
            }
        }
        t += 200;
    }
    let pmt_presence = pmt_presence.expect("1.5.a presence timeout must fire");
    assert!(
        pmt_presence <= ms(610),
        "the first packet past 500 ms from discovery trips 1.5.a: {}",
        pmt_presence.as_millis()
    );
}

/// A PAT section is handled by the PAT reassembler only; the generic SI path
/// that includes PID 0x0000 must not re-check the same section, or a corrupt
/// PAT raises `CRC_error` twice and a good one re-runs every SI side effect.
#[test]
fn pat_sections_are_crc_checked_once() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut pat = build_pat_section(&[(1, 0x0100)]);
    corrupt_crc(&mut pat);
    let events = feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat),
        ms(5),
        ms(1),
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.indicator == Indicator::CrcError)
            .count(),
        1,
        "a corrupted PAT is one CRC fault: {events:#?}"
    );

    let mut clean = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut clean);
    let good = build_pat_section(&[(1, 0x0100)]);
    let events = feed_all(&mut clean, &packetise_section(PID_PAT, &good), ms(5), ms(1));
    assert!(events.is_empty(), "a valid PAT raises nothing: {events:#?}");
    assert_eq!(clean.stats().events, 0);
}

// ── Presence timers on a long healthy stream ───────────────────────────────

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

/// A healthy stream repeats its PAT, PMT and ES PID far more often than the
/// 500 ms / 5 s presence limits. Refreshing the presence timers is what keeps
/// 1.3.a, 1.5.a and 1.6 quiet; every existing test stops before the limits,
/// so a no-op refresh shipped green.
#[test]
fn presence_timers_stay_quiet_on_a_healthy_seven_second_stream() {
    for pcr_bearing in [false, true] {
        let events = healthy_stream_events(pcr_bearing);
        let flagged: Vec<_> = events
            .iter()
            .filter(|e| {
                matches!(
                    e.indicator,
                    Indicator::PatError2 | Indicator::PmtError2 | Indicator::PidError
                )
            })
            .collect();
        assert!(
            flagged.is_empty(),
            "a compliant stream over 7 s (PCR bearing: {pcr_bearing}) must raise no presence error: {flagged:#?}"
        );
    }
}

// ── Presence errors are latched per absence, not per packet ────────────────

/// TR 101 290 v1.4.1 Table 5.0a 1.5.a: a PMT that stays absent is one
/// error, not one per packet. Only the PAT had an emit-once test.
#[test]
fn pmt_timeout_emits_once_not_per_packet() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let pat = build_pat_section(&[(1, 0x0100)]);
    feed_all(
        &mut monitor,
        &packetise_section(PID_PAT, &pat),
        ms(5),
        ms(1),
    );

    let mut events = Vec::new();
    for i in 0..20u64 {
        let pkt = make_ts_packet(0x0300, (i & 0x0F) as u8, false, false, &[], &[0xAB]);
        events.extend(monitor.feed(&pkt, ms(600 + i * 10)).to_vec());
    }
    let pmt_errors: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::PmtError2
                && e.detail.starts_with("no PMT section on program_map_PID")
        })
        .collect();
    assert_eq!(
        pmt_errors.len(),
        1,
        "20 packets past the PMT timeout raise one 1.5.a: {pmt_errors:#?}"
    );
}

/// TR 101 290 v1.4.1 Table 5.0a 1.6: a referenced PID that stays absent is
/// one error, not one per packet.
#[test]
fn pid_timeout_emits_once_not_per_packet() {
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

    let mut events = Vec::new();
    for i in 0..20u64 {
        let pkt = make_ts_packet(0x0300, (i & 0x0F) as u8, false, false, &[], &[0xAB]);
        events.extend(monitor.feed(&pkt, ms(5_100 + i * 10)).to_vec());
    }
    let pid_errors: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::PidError && e.pid == Some(Pid::from_wire_masked(0x0200))
        })
        .collect();
    assert_eq!(
        pid_errors.len(),
        1,
        "20 packets past the 5 s PID timeout raise one 1.6: {pid_errors:#?}"
    );
}

// ── Strict `>` limits are probed exactly at the limit and one ms past it ────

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

#[test]
fn pat_presence_is_strict_at_its_limit() {
    assert!(!pat_presence_fires(505), "exactly 500 ms is clean");
    assert!(pat_presence_fires(506), "501 ms exceeds the limit");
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

#[test]
fn pmt_presence_is_strict_at_its_limit() {
    assert!(!pmt_presence_fires(510), "exactly 500 ms is clean");
    assert!(pmt_presence_fires(511), "501 ms exceeds the limit");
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

#[test]
fn pid_absence_is_strict_at_five_seconds() {
    assert!(!pid_absence_fires(5_010), "exactly 5 s is clean");
    assert!(pid_absence_fires(5_011), "5.001 s exceeds the period");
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

#[test]
fn si_repetition_is_strict_at_ten_seconds() {
    assert!(!si_repetition_fires(10_005), "exactly 10 s is clean");
    assert!(si_repetition_fires(10_006), "10.001 s exceeds the interval");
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

#[test]
fn unreferenced_pid_is_strict_at_its_threshold() {
    assert!(!unreferenced_fires(505), "exactly 500 ms is clean");
    assert!(unreferenced_fires(506), "501 ms exceeds the threshold");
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

#[test]
fn pcr_repetition_is_strict_at_100_ms() {
    assert!(!pcr_repetition_fires(100), "exactly 100 ms is clean");
    assert!(pcr_repetition_fires(101), "101 ms exceeds the limit");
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

#[test]
fn pcr_discontinuity_is_strict_at_its_limit() {
    assert!(
        !pcr_discontinuity_fires(27_000_000 + 2_700_000),
        "a delta of exactly 2 700 000 ticks (100 ms) is clean"
    );
    assert!(
        pcr_discontinuity_fires(27_000_000 + 2_700_001),
        "one tick past the limit is an error"
    );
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

#[test]
fn pts_repetition_is_strict_at_its_limit() {
    assert!(!pts_gap_fires(720), "exactly 700 ms is clean");
    assert!(pts_gap_fires(721), "701 ms exceeds the limit");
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

#[test]
fn other_repetition_is_strict_at_ten_seconds() {
    assert!(!other_repetition_fires(10_005), "exactly 10 s is clean");
    assert!(
        other_repetition_fires(10_006),
        "10.001 s exceeds the interval"
    );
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

#[test]
fn eit_pf_pairing_is_strict_at_its_limit() {
    assert!(!eit_pf_pairing_fires(2_005), "exactly 2 s is clean");
    assert!(eit_pf_pairing_fires(2_006), "2.001 s exceeds the interval");
}

// ── EIT P/F per-section absence (3.6.a) ────────────────────────────────────

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.6.a: while both sections of a P/F
/// sub-table alternate inside the 2 s interval, neither may be reported
/// absent. The polarity here is load-bearing: the naive "both armed" reading
/// fires on every perfectly healthy P/F stream.
#[test]
fn eit_pf_per_section_absence_absent_when_both_sections_alternate() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let sec0 = build_eit_pf_actual_section_keyed(0, 1, 1, 1);
    let sec1 = build_eit_pf_actual_section_keyed(1, 1, 1, 1);
    let mut events = Vec::new();
    let mut t = 5u64;
    while t <= 6_005 {
        let section = if (t - 5).is_multiple_of(1_000) {
            &sec0
        } else {
            &sec1
        };
        events.extend(feed_all(
            &mut monitor,
            &packetise_section(PID_EIT, section),
            ms(t),
            ms(1),
        ));
        t += 500;
    }
    assert!(
        !has_indicator(&events, Indicator::EitError),
        "both P/F sections arrive every second: {events:#?}"
    );
}

/// TR 101 290 v1.4.1 Table 5.0c indicator 3.6.a: section '1' vanishes while
/// section '0' keeps arriving. The absence is reported once, at the first
/// packet strictly past the 2 s interval; the surviving section is never
/// blamed.
#[test]
fn eit_pf_section_vanishing_is_reported_once_past_the_interval() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let sec0 = build_eit_pf_actual_section_keyed(0, 1, 1, 1);
    let sec1 = build_eit_pf_actual_section_keyed(1, 1, 1, 1);
    let mut events = Vec::new();

    let mut t = 5u64;
    while t <= 2_005 {
        let section = if (t - 5).is_multiple_of(1_000) {
            &sec0
        } else {
            &sec1
        };
        events.extend(feed_all(
            &mut monitor,
            &packetise_section(PID_EIT, section),
            ms(t),
            ms(1),
        ));
        t += 500;
    }

    let last_section_1 = 1_505u64;
    let mut at_deadline = Vec::new();
    for t in (2_505u64..=6_505).step_by(500) {
        let raised = feed_all(
            &mut monitor,
            &packetise_section(PID_EIT, &sec0),
            ms(t),
            ms(1),
        );
        if t == last_section_1 + 2_000 {
            at_deadline = raised.clone();
        }
        events.extend(raised);
        if t == last_section_1 + 2_000 {
            events.extend(probe(&mut monitor, ms(t + 1)));
        }
    }

    let eit_errors: Vec<_> = events
        .iter()
        .filter(|e| e.indicator == Indicator::EitError)
        .collect();
    let absence: Vec<_> = eit_errors
        .iter()
        .filter(|e| e.detail.contains("section '1' absent"))
        .collect();
    assert_eq!(
        absence.len(),
        1,
        "section '1' absent once past the interval: {eit_errors:#?}"
    );
    assert_eq!(
        absence[0].at,
        ms(last_section_1 + 2_001),
        "exactly 2.000 s is inside the interval; the verdict waits for 2.001 s"
    );
    assert!(
        !eit_errors
            .iter()
            .any(|e| e.detail.contains("section '0' absent")),
        "the section that keeps arriving must not be blamed: {eit_errors:#?}"
    );
    assert!(
        !has_indicator(&at_deadline, Indicator::EitError),
        "the packet at exactly 2.000 s is clean: {at_deadline:#?}"
    );
}

// ── Legal table_ids on the SI PIDs ─────────────────────────────────────────

/// TR 101 290 v1.4.1 Table 5.0c: NIT (3.1), SDT/BAT (3.5), EIT (3.6) and
/// TDT/TOT (3.8) each allow more than their `_actual` table_id plus stuffing.
/// A legal id that the guard drops is falsely reported.
#[test]
fn legal_table_ids_on_si_pids_are_not_flagged() {
    for (pid, table_id, indicator) in [
        (0x0010u16, 0x72u8, Indicator::NitError),
        (0x0011, 0x46, Indicator::SdtError),
        (0x0011, 0x4A, Indicator::SdtError),
        (0x0011, 0x72, Indicator::SdtError),
        (0x0012, 0x72, Indicator::EitError),
        (0x0014, 0x73, Indicator::TdtError),
        (0x0014, 0x72, Indicator::TdtError),
    ] {
        let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
        acquire_sync(&mut monitor);

        let mut section = build_nit_actual_section();
        section[0] = table_id;
        refresh_crc(&mut section);
        let events = feed_all(
            &mut monitor,
            &packetise_section(pid, &section),
            ms(5),
            ms(1),
        );
        assert!(
            !has_indicator(&events, indicator),
            "table_id 0x{table_id:02X} is legal on PID 0x{pid:04X}: {events:#?}"
        );
    }
}

/// ISO/IEC 13818-1 Table 2-3 reserves 0x0002..=0x000F for future use; TR 101
/// 290 Table 5.0c indicator 3.4 exempts them. 0x0020, just past the range, is
/// an ordinary unreferenced PID.
#[test]
fn reserved_for_future_use_pids_are_exempt_from_unreferenced_pid() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut events = Vec::new();
    for t in [5u64, 605] {
        for &pid in &[0x0002u16, 0x0008, 0x000F, 0x0020] {
            let pkt = make_ts_packet(pid, (t & 0x0F) as u8, false, false, &[], &[0xAB]);
            events.extend(monitor.feed(&pkt, ms(t)).to_vec());
        }
    }

    for &pid in &[0x0002u16, 0x0008, 0x000F] {
        assert!(
            !events.iter().any(|e| {
                e.indicator == Indicator::UnreferencedPid
                    && e.pid == Some(Pid::from_wire_masked(pid))
            }),
            "reserved PID 0x{pid:04X} is exempt from 3.4: {events:#?}"
        );
    }
    let flagged: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::UnreferencedPid
                && e.pid == Some(Pid::from_wire_masked(0x0020))
        })
        .collect();
    assert_eq!(
        flagged.len(),
        1,
        "0x0020 is outside the reserved range and is flagged once: {events:#?}"
    );
}

/// TR 101 290 v1.4.1 Table 5.0b indicator 2.3a for a PCR PID that keeps
/// sending: silence is measured from the last PCR, and exactly 100 ms is
/// still inside the limit. The old test only counted one event over 250 ms,
/// which an immediate error and a correct one both produce.
#[test]
fn pcr_silence_trips_only_past_exactly_100_ms() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let pid: u16 = 0x0200;
    monitor.feed(&pcr_only_packet(pid, 0, 27_000_000), ms(0));

    let mut early = Vec::new();
    for i in 1..=10u8 {
        let pkt = make_ts_packet(pid, i, false, false, &[], &[0xAB]);
        early.extend(monitor.feed(&pkt, ms(u64::from(i) * 10)).to_vec());
    }
    assert!(
        !has_indicator(&early, Indicator::PcrRepetitionError),
        "exactly 100 ms without a PCR is the limit, not a violation: {early:#?}"
    );

    let past = monitor.feed(
        &make_ts_packet(pid, 11, false, false, &[], &[0xAB]),
        ms(110),
    );
    assert!(
        has_indicator(past, Indicator::PcrRepetitionError),
        "110 ms of silence is past the 100 ms limit: {past:#?}"
    );

    let latched = monitor.feed(
        &make_ts_packet(pid, 12, false, false, &[], &[0xAB]),
        ms(120),
    );
    assert!(
        !has_indicator(latched, Indicator::PcrRepetitionError),
        "one silence, one 2.3a: {latched:#?}"
    );
}

// ── PES-header guards in the PTS check ─────────────────────────────────────

/// A PUSI packet whose TS payload is exactly `payload` bytes (the rest of the
/// packet is adaptation-field stuffing).
fn pusi_payload_packet(pid: u16, cc: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
    assert!(payload.len() <= 183, "payload must fit one TS packet");
    let af = vec![0u8; TS_PACKET_SIZE - 5 - payload.len()];
    make_ts_packet(pid, cc, true, true, &af, payload)
}

/// ISO/IEC 13818-1 §2.4.3.6: the PES flags byte lives at offset 6, so a
/// payload shorter than 8 bytes cannot carry a PTS. Every short payload must
/// be rejected without indexing past its end, and must not arm the PID.
#[test]
fn pts_check_rejects_short_pes_payloads_without_arming() {
    let es_pid: u16 = 0x0200;
    let full = [0x00u8, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80];
    for n in 0..=7usize {
        let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
        setup_monitor_with_es(&mut monitor, es_pid);
        let short = pusi_payload_packet(es_pid, 0, &full[..n]);
        monitor.feed(&short, ms(20));

        let pes = make_pes_header_with_pts(0xE0, 10);
        let events = monitor.feed(&make_ts_packet(es_pid, 1, true, false, &[], &pes), ms(900));
        assert!(
            !has_indicator(events, Indicator::PtsError),
            "a {n}-byte PES payload must not arm 2.5: {events:#?}"
        );
    }
}

/// An exactly 8-byte PES header carries both flags bytes; the PTS check must
/// accept it (a second PTS past the limit then reports 2.5).
#[test]
fn pts_check_accepts_an_exactly_eight_byte_pes_header() {
    let es_pid: u16 = 0x0200;
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    setup_monitor_with_es(&mut monitor, es_pid);

    let header = [0x00u8, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80];
    monitor.feed(&pusi_payload_packet(es_pid, 0, &header), ms(20));
    let events = monitor.feed(&pusi_payload_packet(es_pid, 1, &header), ms(800));
    assert!(
        has_indicator(events, Indicator::PtsError),
        "an 8-byte header with PTS_DTS_flags=0b10 arms 2.5: {events:#?}"
    );
}

/// The PES start-code prefix is three bytes; a payload where only one of them
/// is wrong is not a PES header and must not arm the PTS check.
#[test]
fn pts_check_rejects_partial_pes_start_codes_without_arming() {
    let es_pid: u16 = 0x0200;
    for prefix in [[0x01u8, 0x00, 0x01], [0x00, 0x01, 0x01], [0x00, 0x00, 0x02]] {
        let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
        setup_monitor_with_es(&mut monitor, es_pid);

        let mut header = [0x00u8; 8];
        header[..3].copy_from_slice(&prefix);
        header[3] = 0xE0;
        header[6] = 0x80;
        header[7] = 0x80;
        monitor.feed(&pusi_payload_packet(es_pid, 0, &header), ms(20));

        let pes = make_pes_header_with_pts(0xE0, 10);
        let events = monitor.feed(&make_ts_packet(es_pid, 1, true, false, &[], &pes), ms(900));
        assert!(
            !has_indicator(events, Indicator::PtsError),
            "prefix {prefix:02X?} is not a PES start code: {events:#?}"
        );
    }
}

// ── Public label and event-text tables ─────────────────────────────────────

/// The priority labels are published verbatim (TR 101 290 §5.2).
#[test]
fn priority_names_are_literal() {
    assert_eq!(Priority::First.name(), "first priority");
    assert_eq!(Priority::Second.name(), "second priority");
    assert_eq!(Priority::Third.name(), "third priority");
}

/// Every indicator's clause citation is its TR 101 290 table and row.
#[test]
fn indicator_clauses_are_literal() {
    let cases = [
        (
            Indicator::TsSyncLoss,
            "TR 101 290 v1.4.1 Table 5.0a indicator 1.1",
        ),
        (
            Indicator::SyncByteError,
            "TR 101 290 v1.4.1 Table 5.0a indicator 1.2",
        ),
        (
            Indicator::PatError2,
            "TR 101 290 v1.4.1 Table 5.0a indicator 1.3.a",
        ),
        (
            Indicator::ContinuityCountError,
            "TR 101 290 v1.4.1 Table 5.0a indicator 1.4",
        ),
        (
            Indicator::PmtError2,
            "TR 101 290 v1.4.1 Table 5.0a indicator 1.5.a",
        ),
        (
            Indicator::PidError,
            "TR 101 290 v1.4.1 Table 5.0a indicator 1.6",
        ),
        (
            Indicator::TransportError,
            "TR 101 290 v1.4.1 Table 5.0b indicator 2.1",
        ),
        (
            Indicator::CrcError,
            "TR 101 290 v1.4.1 Table 5.0b indicator 2.2",
        ),
        (
            Indicator::PcrRepetitionError,
            "TR 101 290 v1.4.1 Table 5.0b indicator 2.3a",
        ),
        (
            Indicator::PcrDiscontinuityError,
            "TR 101 290 v1.4.1 Table 5.0b indicator 2.3b",
        ),
        (
            Indicator::PtsError,
            "TR 101 290 v1.4.1 Table 5.0b indicator 2.5",
        ),
        (
            Indicator::CatError,
            "TR 101 290 v1.4.1 Table 5.0b indicator 2.6",
        ),
        (
            Indicator::NitError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.1",
        ),
        (
            Indicator::SiRepetitionError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.2",
        ),
        (
            Indicator::UnreferencedPid,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.4",
        ),
        (
            Indicator::SdtError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.5",
        ),
        (
            Indicator::EitError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.6",
        ),
        (
            Indicator::RstError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.7",
        ),
        (
            Indicator::TdtError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.8",
        ),
        (
            Indicator::PcrAccuracyError,
            "TR 101 290 v1.4.1 Table 5.0b indicator 2.4",
        ),
        (
            Indicator::BufferError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.3",
        ),
        (
            Indicator::EmptyBufferError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.9",
        ),
        (
            Indicator::DataDelayError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.10",
        ),
        (
            Indicator::EitPfError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.6.c",
        ),
        (
            Indicator::NitOtherError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.1.b",
        ),
        (
            Indicator::SdtOtherError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.5.b",
        ),
        (
            Indicator::EitOtherError,
            "TR 101 290 v1.4.1 Table 5.0c indicator 3.6.b",
        ),
        (
            Indicator::SiMinGapError,
            "TR 101 290 v1.4.1 Table 5.0c (25 ms minimum-gap dimension of 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8)",
        ),
    ];
    for (indicator, expected) in cases {
        assert_eq!(indicator.clause(), expected, "{indicator:?}");
        assert!(expected.starts_with("TR 101 290 v1.4.1 Table 5.0"));
    }
}

/// The PCR discontinuity detail must report the delta in milliseconds; the
/// 1000/27 000 000 scaling and its operand order are pinned by literal text.
#[test]
fn pcr_discontinuity_detail_reports_delta_in_ms() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    monitor.feed(&pcr_only_packet(0x0200, 0, 27_000_000), ms(0));
    let events = monitor.feed(&pcr_only_packet(0x0200, 1, 27_000_000 + 4_050_000), ms(50));
    let event = events
        .iter()
        .find(|e| e.indicator == Indicator::PcrDiscontinuityError)
        .expect("a 150 ms PCR step must be a 2.3b error");
    assert!(
        event
            .detail
            .contains("PCR delta 150 ms exceeds limit 100 ms"),
        "detail: {}",
        event.detail
    );
}

/// The `_other` repetition details name the table that actually timed out and
/// its own clause, not the EIT fallback.
#[test]
fn other_repetition_details_name_the_table_and_clause() {
    for (pid, section, indicator, table, clause) in [
        (
            0x0010u16,
            build_nit_other_section(0),
            Indicator::NitOtherError,
            "NIT_other (0x41)",
            "(3.1.b)",
        ),
        (
            0x0011,
            build_sdt_other_section(0),
            Indicator::SdtOtherError,
            "SDT_other (0x46)",
            "(3.5.b)",
        ),
    ] {
        let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
        acquire_sync(&mut monitor);
        feed_all(
            &mut monitor,
            &packetise_section(pid, &section),
            ms(5),
            ms(1),
        );
        let events = feed_all(
            &mut monitor,
            &packetise_section(pid, &section),
            secs(15),
            ms(1),
        );
        let event = events
            .iter()
            .find(|e| e.indicator == indicator)
            .expect("a 15 s interval exceeds the 10 s `_other` limit");
        assert!(
            event.detail.contains(table) && event.detail.contains(clause),
            "{indicator:?} detail: {}",
            event.detail
        );
    }
}

#[test]
fn profile_presets_are_pinned() {
    let server = crate::Config::for_profile(broadcast_core::Profile::Server);
    assert_eq!(server.max_tracked_si_keys.get(), 1024);
    let headend = crate::Config::for_profile(broadcast_core::Profile::Headend);
    assert_eq!(headend.max_tracked_si_keys.get(), 1024);
    let embedded = crate::Config::for_profile(broadcast_core::Profile::Embedded);
    let device = crate::Config::for_profile(broadcast_core::Profile::Device);
    assert!(embedded.max_tracked_si_keys <= device.max_tracked_si_keys);
    assert!(device.max_tracked_si_keys <= server.max_tracked_si_keys);
    assert!(server.max_tracked_si_keys <= headend.max_tracked_si_keys);
    assert_eq!(
        headend
            .with_max_tracked_si_keys(crate::preset_units::non_zero(1))
            .max_tracked_si_keys
            .get(),
        1
    );
}

fn tstd_monitor_with_pmt(streams: Vec<dvb_si::tables::pmt::PmtStream<'_>>) -> ConformanceMonitor {
    use broadcast_core::Parse;
    use dvb_si::tables::pmt::PmtSection;

    let pmt = PmtSection::new(
        1,
        dvb_si::tables::SectionVersion::new(0, true, 0, 0),
        Pid::from_const(0x0100),
        Default::default(),
        streams,
    );
    let section_bytes = pmt.serialized_bytes();
    let parsed = PmtSection::parse(&section_bytes).expect("PMT round trip");
    let config = Config::for_profile(broadcast_core::Profile::Device)
        .with_tstd_levels(crate::tstd_model::LevelValues::unknown().with_avc(20_000, 25_000))
        .with_tstd_reporting();
    let mut monitor = ConformanceMonitor::with_config(config);
    monitor
        .main_tstd
        .on_pmt(Pid::from_const(0x0020), &parsed, config.tstd_levels);
    monitor.collect_main_tstd_events(Duration::ZERO);
    monitor
}

// H.222.0 §2.14.3.1 with H.264 Table A-1 level 4.0 (MaxBR 20 000, MaxCPB
// 25 000): EBSn = 1200 x 25 000 / 8 = 3 750 000 bytes; MBSn = BSmux + BSoh =
// (0.004 + 1/750) s x 24 000 000 bit/s = 96 000 + 32 000 bits = 16 000 bytes.
// The MultiplexBuffer descriptor (§2.6.52) belongs to ISO/IEC 14496 SL
// streams and must not resize MBn. MPEG-1 audio is "other audio" (3584 bytes,
// §2.4.2.4); DVB AC-3 is 5696 bytes (ETSI TS 101 154 §4.1.6.11). A private
// PES stream with no audio descriptor (subtitles, teletext) is not a T-STD
// audio stream, and ADTS without a channel count is reported unmodelled.
#[test]
fn tstd_pmt_streams_are_sized_from_the_clauses() {
    use crate::tstd_model::{Buffer, Event, Unmodelled};
    use dvb_si::descriptors::any::DescriptorLoop;
    use dvb_si::descriptors::multiplex_buffer::MultiplexBufferDescriptor;
    use dvb_si::tables::pmt::{PmtStream, StreamType};

    let mux_buffer = MultiplexBufferDescriptor {
        mb_buffer_size: 4096,
        tb_leak_rate: 1,
    }
    .serialized_bytes();
    let ac3 = [0x6A_u8, 0x01, 0x00];
    let monitor = tstd_monitor_with_pmt(vec![
        PmtStream::new(
            StreamType::H264,
            Pid::from_const(0x0100),
            DescriptorLoop::new(&mux_buffer),
        ),
        PmtStream::new(
            StreamType::Mpeg1Audio,
            Pid::from_const(0x0101),
            DescriptorLoop::default(),
        ),
        PmtStream::new(
            StreamType::PesPrivateData,
            Pid::from_const(0x0102),
            DescriptorLoop::new(&ac3),
        ),
        PmtStream::new(
            StreamType::PesPrivateData,
            Pid::from_const(0x0103),
            DescriptorLoop::default(),
        ),
        PmtStream::new(
            StreamType::AacAdts,
            Pid::from_const(0x0104),
            DescriptorLoop::default(),
        ),
    ]);
    let model = monitor.main_tstd();
    let capacity = |pid: u16, buffer| model.buffer_capacity(Pid::from_const(pid), buffer);
    assert_eq!(capacity(0x0100, Buffer::Ebn), Some(3_750_000));
    assert_eq!(capacity(0x0100, Buffer::Mbn), Some(16_000));
    assert_eq!(
        model.leak_rate_bps(Pid::from_const(0x0100)),
        Some(24_000_000)
    );
    assert_eq!(capacity(0x0101, Buffer::Bn), Some(3584));
    assert_eq!(capacity(0x0102, Buffer::Bn), Some(5696));
    assert_eq!(model.stream_config(Pid::from_const(0x0103)), None);
    assert_eq!(capacity(0x0104, Buffer::Bn), None);
    assert!(monitor.tstd_findings().iter().any(|finding| matches!(
        finding,
        Event::Unmodelled { pid, reason: Unmodelled::MissingChannelCount, .. }
            if *pid == Pid::from_const(0x0104)
    )));
    assert!(
        monitor.events().is_empty(),
        "an unmodelled stream is not a TR 101 290 indicator: {:?}",
        monitor.events()
    );
}

trait SerializedBytes {
    fn serialized_bytes(&self) -> Vec<u8>;
}

impl<T: Serialize> SerializedBytes for T {
    fn serialized_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0u8; self.serialized_len()];
        if self.serialize_into(&mut bytes).is_ok() {
            bytes
        } else {
            Vec::new()
        }
    }
}

#[test]
fn tstd_avc_hrd_management_is_reported_unmodelled() {
    use dvb_si::descriptors::any::DescriptorLoop;
    use dvb_si::descriptors::avc_timing_and_hrd::AvcTimingAndHrdDescriptor;
    use dvb_si::tables::pmt::{PmtStream, StreamType};

    let descriptors =
        AvcTimingAndHrdDescriptor::new(true, None, false, false, false).serialized_bytes();
    let monitor = tstd_monitor_with_pmt(vec![PmtStream::new(
        StreamType::H264,
        Pid::from_const(0x0100),
        DescriptorLoop::new(&descriptors),
    )]);
    assert!(monitor.tstd_findings().iter().any(|finding| matches!(
        finding,
        crate::tstd_model::Event::Unmodelled {
            reason: crate::tstd_model::Unmodelled::HrdScheme,
            ..
        }
    )));
    assert!(monitor.events().is_empty());
}

#[test]
fn tstd_tbn_overflows_when_burst_exceeds_rx_by_hand() {
    use crate::tstd::PidStdState;

    // H.222.0 §2.4.2.4: TBSn = 512 bytes; Rxn for other audio =
    // 2 000 000 bit/s = 250 000 byte/s. Over 1 ms exactly 250 bytes drain.
    // 512 - 250 + 300 = 562 bytes, 50 bytes over TBSn.
    let now = Duration::ZERO;
    let mut state = PidStdState::new(250_000, now);
    assert!(!state.tb.feed(512, now));
    let later = now + Duration::from_millis(1);
    assert!(state.tb.feed(300, later));
    assert_eq!(state.tb.occupancy(), 562);
}

// F2: a program whose PCR stops after its first value gives equation 2-5 no
// rate, so its packets cannot be timed. The driver must not hold them
// without bound: with the Device preset at most 4096 packets are held.
// 10 000 video packets follow one PCR, 1 µs of caller time apart (far inside
// the 2.3b limit, so the caller-time fallback never fires).
#[test]
fn tstd_hold_is_bounded_when_pcr_stops() {
    let mut monitor = ConformanceMonitor::with_config(
        Config::for_profile(broadcast_core::Profile::Device).with_tstd_reporting(),
    );
    acquire_sync(&mut monitor);
    let pat = packetise_section(PID_PAT, &build_pat_section(&[(1, 0x0100)]));
    feed_all(&mut monitor, &pat, ms(5), ms(1));
    let pmt = packetise_section(0x0100, &build_pmt_section(1, 0x0200, &[0x0200]));
    feed_all(&mut monitor, &pmt, ms(10), ms(1));
    let af = make_pcr_adaptation(0, 0, false, false);
    let start = ms(20);
    monitor.feed(
        &make_ts_packet(0x0200, 0, true, true, &af, &[0xA5; 176]),
        start,
    );
    for i in 1..10_000_u64 {
        let packet = make_ts_packet(0x0200, (i & 0x0F) as u8, false, false, &[], &[0xA5; 184]);
        monitor.feed(&packet, start + Duration::from_micros(i));
    }
    assert!(
        monitor.main_tstd.held_len() <= 4096,
        "held {} packets after one PCR",
        monitor.main_tstd.held_len()
    );
    assert_eq!(
        monitor.config.tstd_max_held_packets.get(),
        4096,
        "Device preset"
    );
}

// F2: the bound is the caller's, and reaching it is reported once, with the
// packets dropped (no rate yet) rather than timed.
#[test]
fn tstd_hold_limit_is_reported() {
    let mut monitor = ConformanceMonitor::with_config(
        Config::for_profile(broadcast_core::Profile::Device)
            .with_tstd_reporting()
            .with_tstd_max_held_packets(crate::preset_units::non_zero(100)),
    );
    acquire_sync(&mut monitor);
    let pat = packetise_section(PID_PAT, &build_pat_section(&[(1, 0x0100)]));
    feed_all(&mut monitor, &pat, ms(5), ms(1));
    let pmt = packetise_section(0x0100, &build_pmt_section(1, 0x0200, &[0x0200]));
    feed_all(&mut monitor, &pmt, ms(10), ms(1));
    let af = make_pcr_adaptation(0, 0, false, false);
    let start = ms(20);
    monitor.feed(
        &make_ts_packet(0x0200, 0, true, true, &af, &[0xA5; 176]),
        start,
    );
    let mut findings = Vec::new();
    for i in 1..1_000_u64 {
        let packet = make_ts_packet(0x0200, (i & 0x0F) as u8, false, false, &[], &[0xA5; 184]);
        monitor.feed(&packet, start + Duration::from_micros(i));
        findings.extend_from_slice(monitor.tstd_findings());
        assert!(monitor.main_tstd.held_len() <= 100);
    }
    let limits: Vec<_> = findings
        .iter()
        .filter(|f| matches!(f, crate::tstd_model::Event::HoldLimit { .. }))
        .collect();
    assert_eq!(limits.len(), 1, "{findings:?}");
    assert!(matches!(
        limits[0],
        crate::tstd_model::Event::HoldLimit { pid, packets: 101, timed: false }
            if *pid == Pid::from_const(0x0200)
    ));
    assert!(monitor.events().is_empty(), "{:?}", monitor.events());
}
