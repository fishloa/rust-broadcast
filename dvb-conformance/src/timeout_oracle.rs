use crate::{
    ConformanceMonitor, EIT_PF_ACTUAL_TABLE_ID, EIT_PF_SECTIONS, EitSubTableKey, Indicator,
    NIT_ACTUAL_TABLE_ID, PID_EIT, PID_NIT, PID_PAT, PID_SDT_BAT, PID_TDT_TOT, SDT_ACTUAL_TABLE_ID,
    TDT_TABLE_ID,
};
use alloc::format;
use alloc::vec::Vec;
use broadcast_core::Parse;
use core::time::Duration;

impl ConformanceMonitor {
    pub(crate) fn set_oracle_sweeps(&mut self, enabled: bool) {
        self.use_oracle_sweeps = enabled;
    }

    pub(crate) fn oracle_check_eit_pf_pairs(&mut self, t: Duration) {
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

    pub(crate) fn oracle_check_presence_timeouts(&mut self, t: Duration) {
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

// ── Test-only oracle for the exact-deadline timeout gate ────────────────
// The two implementations below are verbatim copies of the pre-gate sweeps.

use alloc::collections::BTreeMap;
use alloc::vec;
use broadcast_core::{Profile, Serialize};
use dvb_si::tables::SectionVersion;
use dvb_si::tables::eit::{EitKind, EitSection, TABLE_ID_PF_ACTUAL};
use dvb_si::tables::pat::{PatEntry, PatSection};
use dvb_si::tables::pmt::{PmtSection, PmtStream, StreamType};
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;

const TS_PACKET_SIZE: usize = 188;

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
    let mut oracle = ConformanceMonitor::with_config(cfg);
    oracle.set_oracle_sweeps(true);
    let mut gated_events = Vec::new();
    let mut oracle_events = Vec::new();
    for (index, (t, packet)) in steps.iter().enumerate() {
        record(&mut gated_events, index, gated.feed(packet, *t));
        record(&mut oracle_events, index, oracle.feed(packet, *t));
    }
    assert_eq!(gated_events, oracle_events, "{name}: event vectors differ");
    let gated_counts: BTreeMap<_, _> = gated
        .indicator_counts()
        .into_iter()
        .map(|count| (count.indicator, count.count))
        .collect();
    let oracle_counts: BTreeMap<_, _> = oracle
        .indicator_counts()
        .into_iter()
        .map(|count| (count.indicator, count.count))
        .collect();
    assert_eq!(
        gated_counts, oracle_counts,
        "{name}: indicator counts differ"
    );
}

#[test]
fn timeout_gate_matches_oracle_on_synthetic_timers() {
    compare_streams("synthetic", &synthetic_stream(), config());
}

#[test]
fn timeout_gate_matches_oracle_on_empty_stream() {
    compare_streams("empty", &[], config());
}

#[test]
fn timeout_gate_matches_oracle_on_epoch_clock() {
    let steps: Vec<_> = synthetic_stream()
        .into_iter()
        .map(|(t, packet)| (t + Duration::from_secs(1_700_000_000), packet))
        .collect();
    compare_streams("epoch", &steps, config());
}

#[test]
fn timeout_gate_matches_oracle_on_real_captures() {
    for rel in [
        "ts/france2.ts",
        "ts/france-tnt-uhf32-si-audio.ts",
        "ts/hotbird-mhp-si.ts",
    ] {
        let Some(data) = test_fixtures::require_bytes(rel, "timeout oracle") else {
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
