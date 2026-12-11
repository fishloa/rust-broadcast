use crate::{ConformanceMonitor, Indicator};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;
use broadcast_core::{Parse, Profile, Serialize};
use core::time::Duration;
use dvb_si::tables::SectionVersion;
use dvb_si::tables::eit::{EitKind, EitSection, TABLE_ID_PF_ACTUAL};
use dvb_si::tables::pat::{PatEntry, PatSection};
use dvb_si::tables::pmt::{PmtSection, PmtStream, StreamType};
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;

const TS_PACKET_SIZE: usize = 188;

impl ConformanceMonitor {
    pub(crate) fn force_sweep_every_packet(&mut self) {
        self.force_sweep_every_packet = true;
    }

    pub(crate) fn oracle_crc_error(&mut self, section_bytes: &[u8], pid: Pid, t: Duration) {
        let section = match mpeg_ts::section::Section::parse(section_bytes) {
            Ok(s) => s,
            Err(_) => return,
        };
        if let Err(mpeg_ts::error::Error::CrcMismatch(..)) = section.validate_crc() {
            self.emit(
                Indicator::CrcError,
                Some(pid),
                t,
                format!(
                    "CRC-32 mismatch on PID 0x{:04X} (table_id 0x{:02X})",
                    pid, section.table_id
                ),
            );
        }
    }
}

fn pat_section() -> Vec<u8> {
    let pat = PatSection::new(
        1,
        0,
        true,
        0,
        0,
        vec![PatEntry::new(1, Pid::from_wire_masked(0x0100))],
    );
    let mut bytes = vec![0u8; pat.serialized_len()];
    pat.serialize_into(&mut bytes).unwrap();
    bytes
}

fn pmt_section() -> Vec<u8> {
    let pmt = PmtSection::new(
        1,
        SectionVersion::new(0, true, 0, 0),
        Pid::try_new(0x0101).expect("pid fits the 13-bit field"),
        Default::default(),
        vec![PmtStream::new(
            StreamType::Mpeg2Video,
            Pid::from_wire_masked(0x0101),
            Default::default(),
        )],
    );
    let mut bytes = vec![0u8; pmt.serialized_len()];
    pmt.serialize_into(&mut bytes).unwrap();
    bytes
}

fn eit_section(section_number: u8, service_id: u16) -> Vec<u8> {
    let eit = EitSection::new(
        EitKind::PresentFollowingActual,
        TABLE_ID_PF_ACTUAL,
        service_id,
        SectionVersion::new(0, true, section_number, 0),
        1,
        1,
        0,
        TABLE_ID_PF_ACTUAL,
        vec![],
    );
    let mut bytes = vec![0u8; eit.serialized_len()];
    eit.serialize_into(&mut bytes).unwrap();
    bytes
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Observed {
    packet: usize,
    indicator: &'static str,
    pid: Option<u16>,
    at: Duration,
    detail: alloc::string::String,
}

fn record(events: &mut Vec<Observed>, packet: usize, feed: &[crate::ConformanceEvent]) {
    events.extend(feed.iter().map(|event| Observed {
        packet,
        indicator: event.indicator.name(),
        pid: event.pid.map(Pid::value),
        at: event.at,
        detail: event.detail.clone(),
    }));
}

fn config() -> crate::Config {
    crate::Config::for_profile(Profile::Headend)
        .with_pat_max_interval(Duration::from_millis(40))
        .with_pmt_max_interval(Duration::from_millis(40))
        .with_pid_error_period(Duration::from_millis(60))
        .with_si_eit_pf_interval(Duration::from_millis(80))
        .with_unreferenced_pid_period(Duration::from_millis(50))
}

fn synthetic_stream() -> Vec<(Duration, [u8; TS_PACKET_SIZE])> {
    let mut steps: Vec<(Duration, [u8; TS_PACKET_SIZE])> = Vec::new();
    let mut packetisers: BTreeMap<u16, SectionPacketiser> = BTreeMap::new();
    let mut add = |steps: &mut Vec<_>, pid: u16, sections: Vec<Vec<u8>>, t: Duration| {
        let packetiser = packetisers
            .entry(pid)
            .or_insert_with(|| SectionPacketiser::new(Pid::from_wire_masked(pid)));
        let refs: Vec<&[u8]> = sections.iter().map(Vec::as_slice).collect();
        for packet in packetiser.packetise(&refs) {
            steps.push((t, packet));
        }
    };
    add(&mut steps, 0x0000, vec![pat_section()], Duration::ZERO);
    add(&mut steps, 0x0100, vec![pmt_section()], Duration::ZERO);
    add(
        &mut steps,
        0x0012,
        vec![eit_section(0, 1), eit_section(1, 1), eit_section(0, 2)],
        Duration::ZERO,
    );
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for index in 0..240u64 {
        let t = Duration::from_millis(index * 2);
        match index {
            50 => {
                add(&mut steps, 0x0000, vec![pat_section()], t);
                add(&mut steps, 0x0100, vec![pmt_section()], t);
                add(
                    &mut steps,
                    0x0012,
                    vec![eit_section(0, 1), eit_section(0, 2)],
                    t,
                );
            }
            100 => add(&mut steps, 0x0000, vec![pat_section()], t),
            150 => add(&mut steps, 0x0012, vec![eit_section(1, 1)], t),
            _ => {}
        }
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let key = ((seed >> 32) as u16 & 0x3F).wrapping_add(1);
        let number = ((seed >> 48) & 1) as u8;
        add(&mut steps, 0x0012, vec![eit_section(number, key)], t);
        let mut unref = [0xFFu8; TS_PACKET_SIZE];
        unref[0] = 0x47;
        unref[1] = 0x1F;
        unref[2] = 0xFF;
        unref[3] = 0x10;
        steps.push((t, unref));
    }
    steps
}

fn compare_streams(name: &str, steps: &[(Duration, [u8; TS_PACKET_SIZE])], cfg: crate::Config) {
    let mut gated = ConformanceMonitor::with_config(cfg);
    let mut forced = ConformanceMonitor::with_config(cfg);
    forced.force_sweep_every_packet();
    let mut gated_events = Vec::new();
    let mut forced_events = Vec::new();
    for (index, (t, packet)) in steps.iter().enumerate() {
        record(&mut gated_events, index, gated.feed(packet, *t));
        record(&mut forced_events, index, forced.feed(packet, *t));
    }
    assert_eq!(gated_events, forced_events, "{name}: event vectors differ");
    let gated_counts: BTreeMap<_, _> = gated
        .indicator_counts()
        .into_iter()
        .map(|count| (count.indicator, count.count))
        .collect();
    let forced_counts: BTreeMap<_, _> = forced
        .indicator_counts()
        .into_iter()
        .map(|count| (count.indicator, count.count))
        .collect();
    assert_eq!(
        gated_counts, forced_counts,
        "{name}: indicator counts differ"
    );
}

#[test]
fn timeout_gate_matches_forced_sweeps_on_synthetic_timers() {
    compare_streams("synthetic", &synthetic_stream(), config());
}

#[test]
fn timeout_gate_matches_forced_sweeps_on_empty_stream() {
    compare_streams("empty", &[], config());
}

#[test]
fn timeout_gate_matches_forced_sweeps_on_epoch_clock() {
    let steps: Vec<_> = synthetic_stream()
        .into_iter()
        .map(|(t, packet)| (t + Duration::from_secs(1_700_000_000), packet))
        .collect();
    compare_streams("epoch", &steps, config());
}

#[test]
fn timeout_gate_matches_forced_sweeps_on_real_captures() {
    for rel in [
        "ts/france2.ts",
        "ts/france-tnt-uhf32-si-audio.ts",
        "ts/hotbird-mhp-si.ts",
    ] {
        let Some(data) = test_fixtures::require_bytes(rel, "timeout gate") else {
            continue;
        };
        let steps: Vec<_> = data
            .chunks_exact(TS_PACKET_SIZE)
            .enumerate()
            .map(|(index, chunk)| {
                let mut packet = [0xFFu8; TS_PACKET_SIZE];
                packet.copy_from_slice(chunk);
                (Duration::from_micros(index as u64 * 40), packet)
            })
            .collect();
        compare_streams(rel, &steps, crate::Config::for_profile(Profile::Headend));
    }
}
#[test]
fn single_parse_crc_matches_legacy_on_random_and_real_sections() {
    use mpeg_ts::section::Section;
    use mpeg_ts::ts::{SectionReassembler, TS_PACKET_SIZE, TsPacket};

    let mut sections: Vec<Vec<u8>> = Vec::new();
    let data = test_fixtures::read("ts/france2.ts");
    let mut reassembler = SectionReassembler::default();
    for packet in data.chunks_exact(TS_PACKET_SIZE) {
        let Ok(parsed) = TsPacket::parse(packet) else {
            continue;
        };
        if parsed.header.pid.value() != 0 {
            continue;
        }
        if let Some(payload) = parsed.payload {
            reassembler.feed(payload, parsed.header.pusi);
        }
        while let Some(section) = reassembler.pop_section() {
            sections.push(section.to_vec());
        }
    }
    assert!(!sections.is_empty(), "france2.ts must carry PAT sections");

    let mut seed = 0xD1B5_4A32_D192_ED03u64;
    let mut cases = Vec::new();
    for section in &sections {
        for variant in 0..4u8 {
            let mut bytes = section.clone();
            match variant {
                1 => {
                    let last = bytes.len() - 1;
                    bytes[last] ^= 0xFF;
                }
                2 if bytes.len() > 4 => bytes[3] ^= 0xFF,
                3 => bytes.truncate(3),
                _ => {}
            }
            cases.push(bytes);
        }
    }
    for _ in 0..256u64 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let template = &sections[(seed as usize) % sections.len()];
        let mut bytes = template.clone();
        let offset = ((seed >> 32) as usize) % bytes.len();
        bytes[offset] ^= ((seed >> 48) & 0xFF) as u8 | 1;
        cases.push(bytes);
    }

    for (index, bytes) in cases.iter().enumerate() {
        let pid = Pid::from_wire_masked((index % 4) as u16);
        let at = Duration::from_millis(index as u64);
        let mut legacy = ConformanceMonitor::for_profile(Profile::Headend);
        legacy.oracle_crc_error(bytes, pid, at);
        let mut new = ConformanceMonitor::for_profile(Profile::Headend);
        if let Ok(section) = Section::parse(bytes) {
            let crc = section.validate_crc();
            new.report_crc(section.table_id, &crc, pid, at);
        }
        let legacy_events: Vec<_> = legacy
            .events
            .iter()
            .filter(|event| event.indicator == Indicator::CrcError)
            .collect();
        let new_events: Vec<_> = new
            .events
            .iter()
            .filter(|event| event.indicator == Indicator::CrcError)
            .collect();
        assert_eq!(legacy_events, new_events, "CRC case {index} differs");
    }
}
