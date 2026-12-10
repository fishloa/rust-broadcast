//! TR 101 290 indicators proved on real faulty streams.
//!
//! Every row names one indicator, the capture it is raised on and how the
//! capture got its fault:
//!
//! - `Proof::Real`: the capture itself is faulty (a recording with continuity
//!   errors, transport errors, CRC errors, scrambled packets, ...). Where an
//!   outside analyser reports the same fault the test also asserts that
//!   agreement (`oracle`).
//! - `Proof::Derived`: a clean stretch of a real capture with one documented,
//!   deterministic fault injected by `Fault` (drop a PID for a window, corrupt
//!   two sync bytes, jump a PCR, re-PID one PAT packet). The unfaulted capture
//!   must raise none of that indicator, so the injected fault is the cause.
//!
//! Indicators with no real or derived stream are listed in `UNPROVED` with the
//! reason; they remain proved on hand-built streams only (`src/tests.rs`).
//! Packet arrival time is the capture's own PCR timeline (linear between
//! consecutive PCRs of the first PCR PID), not an invented bitrate.

use core::time::Duration;
use std::collections::BTreeMap;
use std::process::Command;

use dvb_conformance::{ConformanceMonitor, Indicator, Priority};
use mpeg_ts::ts::TsPacket;
use test_fixtures::process::{output_bounded, require_tool};

const TS: usize = 188;
const PID_MASK: u16 = 0x1FFF;
const PUSI: u8 = 0x40;
const PCR_FLAG: u8 = 0x10;
const AF_PRESENT: u8 = 0x20;
const TICKS_PER_SEC: u64 = 27_000_000;
const PCR_BASE_MODULUS: u64 = 1 << 33;
const PCR_EXT_RATIO: u64 = 300;
const PCR_BYTES_AT: usize = 6;
const BAD_SYNC: u8 = 0x00;
const ORACLE_DEADLINE: Duration = Duration::from_secs(120);

type Packet = [u8; TS];

fn pid_of(p: &Packet) -> u16 {
    (u16::from(p[1] & 0x1F) << 8 | u16::from(p[2])) & PID_MASK
}

fn pcr_of(p: &Packet) -> Option<u64> {
    let packet = TsPacket::parse(p).ok()?;
    let pcr = packet.adaptation_field()?.ok()?.pcr?;
    Some(pcr.to_clock27().ok()?.ticks())
}

fn load(rel: &str, who: &str) -> Option<Vec<Packet>> {
    let bytes = test_fixtures::require_bytes(rel, who)?;
    Some(
        bytes
            .chunks_exact(TS)
            .map(|c| <Packet>::try_from(c).expect("188-byte chunk"))
            .collect(),
    )
}

const FALLBACK_PACKET_TIME: Duration = Duration::from_micros(40);

fn timeline(packets: &[Packet]) -> Vec<Duration> {
    let mut anchors: Vec<(usize, u64)> = Vec::new();
    let mut pcr_pid = None;
    for (i, p) in packets.iter().enumerate() {
        if let Some(t) = pcr_of(p) {
            let pid = pid_of(p);
            if *pcr_pid.get_or_insert(pid) == pid && anchors.last().is_none_or(|a| t > a.1) {
                anchors.push((i, t));
            }
        }
    }
    if anchors.len() < 2 {
        return (0..packets.len())
            .map(|i| FALLBACK_PACKET_TIME * u32::try_from(i).expect("index fits"))
            .collect();
    }
    let ticks = |i: usize| -> f64 {
        let k = anchors
            .partition_point(|a| a.0 <= i)
            .clamp(1, anchors.len() - 1);
        let (i0, t0) = anchors[k - 1];
        let (i1, t1) = anchors[k];
        let frac = (i as f64 - i0 as f64) / (i1 - i0) as f64;
        (t0 as f64 + frac * (t1 - t0) as f64) - anchors[0].1 as f64
    };
    (0..packets.len())
        .map(|i| Duration::from_secs_f64(ticks(i).max(0.0) / TICKS_PER_SEC as f64))
        .collect()
}

#[derive(Clone, Copy)]
enum Fault {
    DropPid {
        pid: u16,
        from_ms: u64,
        to_ms: u64,
    },
    DropTables {
        pid: u16,
        table_ids: &'static [u8],
        section: Option<u8>,
        from_ms: u64,
        to_ms: u64,
    },
    CorruptSync {
        at: usize,
        run: usize,
    },
    PcrJump {
        pid: u16,
        after_ms: u64,
        ticks: u64,
    },
    RePid {
        from: u16,
        to: u16,
        nth: usize,
    },
}

impl Fault {
    fn describe(self) -> String {
        match self {
            Fault::DropPid {
                pid,
                from_ms,
                to_ms,
            } => {
                format!("drop every packet of PID 0x{pid:04X} between {from_ms} ms and {to_ms} ms")
            }
            Fault::DropTables {
                pid,
                table_ids,
                section,
                from_ms,
                to_ms,
            } => format!(
                "drop the sections with table_id {table_ids:02X?} (section_number {section:?}) on PID 0x{pid:04X} between {from_ms} ms and {to_ms} ms"
            ),
            Fault::CorruptSync { at, run } => {
                format!("overwrite the sync byte of {run} consecutive packets from packet {at}")
            }
            Fault::PcrJump {
                pid,
                after_ms,
                ticks,
            } => format!(
                "add {ticks} ticks of 27 MHz to every PCR of PID 0x{pid:04X} after {after_ms} ms, discontinuity_indicator left clear"
            ),
            Fault::RePid { from, to, nth } => {
                format!("move packet number {nth} of PID 0x{from:04X} onto PID 0x{to:04X}")
            }
        }
    }
}

fn ms(t: Duration) -> u64 {
    u64::try_from(t.as_millis()).expect("millis fit")
}

const SECTION_NUMBER_AT: usize = 6;

fn table_and_section_of(p: &Packet) -> Option<(u8, u8)> {
    if p[1] & PUSI == 0 || p[3] & 0x10 == 0 {
        return None;
    }
    let start = if p[3] & AF_PRESENT != 0 {
        5 + usize::from(p[4])
    } else {
        4
    };
    let off = start + 1 + usize::from(*p.get(start)?);
    Some((*p.get(off)?, *p.get(off + SECTION_NUMBER_AT)?))
}

fn rewrite_pcr(p: &mut Packet, add: u64) {
    let raw = &mut p[PCR_BYTES_AT..PCR_BYTES_AT + 6];
    let base = u64::from(raw[0]) << 25
        | u64::from(raw[1]) << 17
        | u64::from(raw[2]) << 9
        | u64::from(raw[3]) << 1
        | u64::from(raw[4] >> 7);
    let ext = u64::from(raw[4] & 1) << 8 | u64::from(raw[5]);
    let total = (base * PCR_EXT_RATIO + ext + add) % (PCR_BASE_MODULUS * PCR_EXT_RATIO);
    let (nb, ne) = (total / PCR_EXT_RATIO, total % PCR_EXT_RATIO);
    raw[0] = (nb >> 25) as u8;
    raw[1] = (nb >> 17) as u8;
    raw[2] = (nb >> 9) as u8;
    raw[3] = (nb >> 1) as u8;
    raw[4] = ((nb & 1) as u8) << 7 | 0x7E | (ne >> 8) as u8;
    raw[5] = ne as u8;
}

fn apply(fault: Fault, packets: &[Packet], times: &[Duration]) -> (Vec<Packet>, Vec<Duration>) {
    let mut out = Vec::with_capacity(packets.len());
    let mut out_t = Vec::with_capacity(packets.len());
    let mut dropping: BTreeMap<u16, bool> = BTreeMap::new();
    let mut seen_nth = 0usize;
    for (i, (p, t)) in packets.iter().zip(times).enumerate() {
        let mut p = *p;
        let pid = pid_of(&p);
        let now = ms(*t);
        let keep = match fault {
            Fault::DropPid {
                pid: d,
                from_ms,
                to_ms,
            } => !(pid == d && (from_ms..to_ms).contains(&now)),
            Fault::DropTables {
                pid: d,
                table_ids,
                section,
                from_ms,
                to_ms,
            } => {
                if pid != d {
                    true
                } else {
                    if let Some((tid, sec)) = table_and_section_of(&p) {
                        dropping.insert(
                            pid,
                            table_ids.contains(&tid)
                                && section.is_none_or(|s| s == sec)
                                && (from_ms..to_ms).contains(&now),
                        );
                    }
                    !dropping.get(&pid).copied().unwrap_or(false)
                }
            }
            Fault::CorruptSync { at, run } => {
                if (at..at + run).contains(&i) {
                    p[0] = BAD_SYNC;
                }
                true
            }
            Fault::PcrJump {
                pid: d,
                after_ms,
                ticks,
            } => {
                if pid == d
                    && now >= after_ms
                    && p[3] & AF_PRESENT != 0
                    && p[4] > 0
                    && p[5] & PCR_FLAG != 0
                {
                    rewrite_pcr(&mut p, ticks);
                }
                true
            }
            Fault::RePid { from, to, nth } => {
                if pid == from {
                    if seen_nth == nth {
                        p[1] = (p[1] & !0x1F) | (to >> 8) as u8;
                        p[2] = (to & 0xFF) as u8;
                    }
                    seen_nth += 1;
                }
                true
            }
        };
        if keep {
            out.push(p);
            out_t.push(*t);
        }
    }
    (out, out_t)
}

#[derive(Debug, PartialEq, Eq)]
struct Hit {
    count: usize,
    first_packet: usize,
}

fn run_monitor(packets: &[Packet], times: &[Duration]) -> BTreeMap<&'static str, (Indicator, Hit)> {
    let mut m = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    let mut seen: BTreeMap<&'static str, (Indicator, Hit)> = BTreeMap::new();
    for (i, (p, t)) in packets.iter().zip(times).enumerate() {
        for e in m.feed(p, *t) {
            seen.entry(e.indicator.name())
                .and_modify(|(_, h)| h.count += 1)
                .or_insert((
                    e.indicator,
                    Hit {
                        count: 1,
                        first_packet: i,
                    },
                ));
        }
    }
    seen
}

fn hit<'a>(seen: &'a BTreeMap<&'static str, (Indicator, Hit)>, ind: Indicator) -> Option<&'a Hit> {
    seen.get(ind.name()).map(|(_, h)| h)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Proof {
    Real,
    Derived,
}

#[derive(Clone, Copy)]
enum Oracle {
    None,
    TsanalyzeTransportErrors,
    ContinuityCheck,
    TsanalyzeUnreferenced,
}

struct Row {
    indicator: Indicator,
    capture: &'static str,
    proof: Proof,
    fault: Option<Fault>,
    count: usize,
    first_packet: usize,
    oracle: Oracle,
    note: &'static str,
}

const BASE_PCR: &str = "ts/transformers-eia608-h264.ts";
const BASE_SI: &str = "ts/france-tnt-uhf32-si-audio.ts";
const PAT_PID: u16 = 0;
const EIT_PID: u16 = 0x12;
const RST_PID: u16 = 0x13;
const TDT_PID: u16 = 0x14;
const PMT_PID: u16 = 480;
const VIDEO_PID: u16 = 481;
const EIT_OTHER: &[u8] = &[0x4F];
const EIT_PF_ACTUAL: &[u8] = &[0x4E];
const TDT_TOT: &[u8] = &[0x70, 0x73];
const PCR_STEP_TICKS: u64 = TICKS_PER_SEC * 2;
const EIT_PF_FOLLOWING: u8 = 1;

fn derived(
    indicator: Indicator,
    capture: &'static str,
    fault: Fault,
    count: usize,
    first_packet: usize,
    note: &'static str,
) -> Row {
    Row {
        indicator,
        capture,
        proof: Proof::Derived,
        fault: Some(fault),
        count,
        first_packet,
        oracle: Oracle::None,
        note,
    }
}

fn real(
    indicator: Indicator,
    capture: &'static str,
    count: usize,
    first_packet: usize,
    oracle: Oracle,
    note: &'static str,
) -> Row {
    Row {
        indicator,
        capture,
        proof: Proof::Real,
        fault: None,
        count,
        first_packet,
        oracle,
        note,
    }
}

fn rows() -> Vec<Row> {
    use Indicator as I;
    vec![
        derived(
            I::TsSyncLoss,
            BASE_PCR,
            Fault::CorruptSync { at: 1000, run: 2 },
            1,
            1001,
            "two consecutive bad sync bytes after acquisition",
        ),
        derived(
            I::SyncByteError,
            BASE_PCR,
            Fault::CorruptSync { at: 1000, run: 1 },
            1,
            1000,
            "one corrupted sync byte",
        ),
        derived(
            I::PatError2,
            BASE_PCR,
            Fault::DropPid {
                pid: PAT_PID,
                from_ms: 1000,
                to_ms: 4000,
            },
            1,
            8232,
            "PAT absent for 3 s",
        ),
        derived(
            I::PmtError2,
            BASE_PCR,
            Fault::DropPid {
                pid: PMT_PID,
                from_ms: 1000,
                to_ms: 4000,
            },
            1,
            8273,
            "PMT absent for 3 s",
        ),
        derived(
            I::PidError,
            BASE_PCR,
            Fault::DropPid {
                pid: VIDEO_PID,
                from_ms: 1000,
                to_ms: 9000,
            },
            1,
            8161,
            "referenced video PID absent for 8 s",
        ),
        derived(
            I::PcrRepetitionError,
            BASE_PCR,
            Fault::DropPid {
                pid: VIDEO_PID,
                from_ms: 2000,
                to_ms: 2400,
            },
            1,
            12145,
            "400 ms of the PCR PID removed",
        ),
        derived(
            I::PcrDiscontinuityError,
            BASE_PCR,
            Fault::PcrJump {
                pid: VIDEO_PID,
                after_ms: 3000,
                ticks: PCR_STEP_TICKS,
            },
            1,
            18156,
            "PCR steps forward 2 s without the discontinuity flag",
        ),
        derived(
            I::RstError,
            BASE_PCR,
            Fault::RePid {
                from: PAT_PID,
                to: RST_PID,
                nth: 2,
            },
            1,
            1528,
            "one PAT section on the RST PID",
        ),
        derived(
            I::EitError,
            BASE_SI,
            Fault::DropTables {
                pid: EIT_PID,
                table_ids: EIT_PF_ACTUAL,
                section: None,
                from_ms: 5000,
                to_ms: 40000,
            },
            2,
            9473,
            "EIT p/f actual removed for 35 s",
        ),
        derived(
            I::EitOtherError,
            BASE_SI,
            Fault::DropTables {
                pid: EIT_PID,
                table_ids: EIT_OTHER,
                section: None,
                from_ms: 5000,
                to_ms: 40000,
            },
            2,
            57017,
            "EIT other sections removed for 35 s",
        ),
        derived(
            I::TdtError,
            BASE_SI,
            Fault::DropTables {
                pid: TDT_PID,
                table_ids: TDT_TOT,
                section: None,
                from_ms: 5000,
                to_ms: 55000,
            },
            1,
            45288,
            "TDT/TOT removed for 50 s",
        ),
        derived(
            I::EitPfError,
            BASE_SI,
            Fault::DropTables {
                pid: EIT_PID,
                table_ids: EIT_PF_ACTUAL,
                section: Some(EIT_PF_FOLLOWING),
                from_ms: 0,
                to_ms: 100_000,
            },
            5,
            2997,
            "EIT p/f following sections removed from the start",
        ),
        real(
            I::ContinuityCountError,
            "suites/tsduck/input/test-059.ts",
            143,
            751,
            Oracle::ContinuityCheck,
            "recording with continuity gaps",
        ),
        real(
            I::ContinuityCountError,
            "suites/tsduck/input/test-084.ts",
            5,
            30000,
            Oracle::ContinuityCheck,
            "recording with continuity gaps",
        ),
        real(
            I::ContinuityCountError,
            "suites/tsduck/input/test-089.ts",
            167,
            871,
            Oracle::ContinuityCheck,
            "recording with continuity gaps",
        ),
        real(
            I::ContinuityCountError,
            "suites/tsduck/input/test-092.ts",
            289,
            2051,
            Oracle::ContinuityCheck,
            "recording with continuity gaps",
        ),
        real(
            I::TransportError,
            "suites/tsduck/input/test-143.ts",
            19,
            20,
            Oracle::TsanalyzeTransportErrors,
            "packets with transport_error_indicator set",
        ),
        real(
            I::CrcError,
            "suites/tsduck/input/test-143.ts",
            10,
            759,
            Oracle::None,
            "PMT sections with a bad CRC-32",
        ),
        real(
            I::CrcError,
            "suites/tsduck/input/test-184.ts",
            1,
            2972,
            Oracle::None,
            "an EIT section with a bad CRC-32",
        ),
        real(
            I::PcrDiscontinuityError,
            "suites/tsduck/input/test-143.ts",
            4,
            786,
            Oracle::None,
            "PCR leaps without the discontinuity flag",
        ),
        real(
            I::PcrRepetitionError,
            "suites/tsduck/input/test-062.ts",
            39,
            2912,
            Oracle::None,
            "a PCR PID repeating every 231 ms",
        ),
        real(
            I::PtsError,
            "ts/france2.ts",
            1,
            14201,
            Oracle::None,
            "a 912 ms video PTS gap",
        ),
        real(
            I::CatError,
            "suites/tsduck/input/test-143.ts",
            1,
            4,
            Oracle::None,
            "scrambled packets and no CAT",
        ),
        real(
            I::UnreferencedPid,
            "suites/tsduck/input/test-143.ts",
            48,
            1982,
            Oracle::TsanalyzeUnreferenced,
            "PIDs carried but never referenced",
        ),
        real(
            I::SiMinGapError,
            "suites/tsduck/input/test-120.ts",
            25,
            5,
            Oracle::None,
            "TDT sections 40 us apart",
        ),
        real(
            I::PidError,
            "suites/tsduck/input/test-084.ts",
            5,
            21912,
            Oracle::None,
            "referenced PIDs that stop",
        ),
        real(
            I::EitError,
            "suites/tsduck/input/test-059.ts",
            3,
            17697,
            Oracle::None,
            "EIT p/f actual gaps",
        ),
        real(
            I::NitError,
            BASE_SI,
            1,
            74390,
            Oracle::None,
            "NIT actual repetition outside 10 s",
        ),
        real(
            I::SdtError,
            BASE_SI,
            13,
            6110,
            Oracle::None,
            "SDT actual repetition outside 2 s",
        ),
        real(
            I::SiRepetitionError,
            BASE_SI,
            14,
            6110,
            Oracle::None,
            "SI repetition outside its maximum interval",
        ),
    ]
}

const UNPROVED: &[(Indicator, &str)] = &[
    (
        Indicator::TstdEvent,
        "typed H.222.0 §2.4.2 finding, not a TR 101 290 measurement indicator",
    ),
    (
        Indicator::PcrAccuracyError,
        "never emitted: needs +/-500 ns hardware arrival timestamps",
    ),
    (
        Indicator::NitOtherError,
        "no real capture carries NIT other sections",
    ),
    (
        Indicator::SdtOtherError,
        "the captures carrying SDT other sections are too short, or their PCR timeline jumps, to span 10 s",
    ),
    (
        Indicator::BufferError,
        "partial T-STD model; raised by real conformant captures under an approximate clock, so not a proof of a true fault",
    ),
    (
        Indicator::EmptyBufferError,
        "partial T-STD model; raised by real conformant captures, no stream is known faulty at this level",
    ),
    (
        Indicator::DataDelayError,
        "partial T-STD model; raised by real conformant captures, no stream is known faulty at this level",
    ),
];

fn run_tool(tool: &str, args: &[&str]) -> String {
    let out = output_bounded(Command::new(tool).args(args), ORACLE_DEADLINE).expect("oracle runs");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn analyze_field(report: &str, name: &str) -> u64 {
    let key = format!("{name}=");
    report
        .lines()
        .find(|l| l.starts_with("ts:"))
        .and_then(|l| l.split(':').find_map(|f| f.strip_prefix(key.as_str())))
        .and_then(|v| v.parse().ok())
        .expect("tsanalyze field")
}

fn check_oracle(row: &Row, path: &str, found: &Hit) {
    match row.oracle {
        Oracle::None => {}
        Oracle::TsanalyzeTransportErrors => {
            if !require_tool("tsanalyze", "--version", "REQUIRE_TSDUCK") {
                return;
            }
            let report = run_tool("tsanalyze", &["--normalized", path]);
            assert_eq!(
                analyze_field(&report, "transporterrors") as usize,
                found.count,
                "{}: tsanalyze disagrees on transport errors",
                row.capture
            );
        }
        Oracle::ContinuityCheck => {
            if !require_tool("tsp", "--version", "REQUIRE_TSDUCK") {
                return;
            }
            let report = run_tool(
                "tsp",
                &["-I", "file", path, "-P", "continuity", "-O", "drop"],
            );
            let theirs = report
                .lines()
                .filter(|l| l.starts_with("* continuity"))
                .count();
            assert_eq!(
                theirs, found.count,
                "{}: tsp -P continuity disagrees",
                row.capture
            );
        }
        Oracle::TsanalyzeUnreferenced => {
            if !require_tool("tsanalyze", "--version", "REQUIRE_TSDUCK") {
                return;
            }
            let report = run_tool("tsanalyze", &["--normalized", path]);
            assert!(
                analyze_field(&report, "unreferencedpids") > 0,
                "{}: tsanalyze sees no unreferenced PID",
                row.capture
            );
        }
    }
}

#[test]
fn every_indicator_is_proved_or_declared_unproved() {
    use Indicator as I;
    let claimed = [
        I::TsSyncLoss,
        I::SyncByteError,
        I::PatError2,
        I::ContinuityCountError,
        I::PmtError2,
        I::PidError,
        I::TransportError,
        I::CrcError,
        I::PcrRepetitionError,
        I::PcrDiscontinuityError,
        I::PcrAccuracyError,
        I::PtsError,
        I::CatError,
        I::NitError,
        I::NitOtherError,
        I::SiRepetitionError,
        I::UnreferencedPid,
        I::SdtError,
        I::SdtOtherError,
        I::EitError,
        I::EitOtherError,
        I::EitPfError,
        I::RstError,
        I::TdtError,
        I::SiMinGapError,
        I::BufferError,
        I::EmptyBufferError,
        I::DataDelayError,
        I::TstdEvent,
    ];
    assert_eq!(claimed.len(), 29, "the README claims 29 indicator variants");
    let rows = rows();
    for ind in claimed {
        let proved = rows.iter().filter(|r| r.indicator == ind).count();
        let declared = UNPROVED.iter().filter(|(i, _)| *i == ind).count();
        assert_eq!(
            (proved > 0) as usize + declared,
            1,
            "{}: exactly one of a proving row or an UNPROVED entry",
            ind.name()
        );
    }
}

#[test]
fn each_indicator_fires_on_its_real_or_derived_stream() {
    for row in rows() {
        let Some(path) = test_fixtures::require(row.capture, "dvb-conformance real_faults") else {
            continue;
        };
        let packets = load(row.capture, "dvb-conformance real_faults").expect("fixture present");
        let times = timeline(&packets);
        let clean = run_monitor(&packets, &times);
        let (fp, ft) = match row.fault {
            Some(f) => apply(f, &packets, &times),
            None => (packets.clone(), times.clone()),
        };
        let seen = run_monitor(&fp, &ft);
        let label = format!(
            "{} on {} ({:?}: {})",
            row.indicator.name(),
            row.capture,
            row.proof,
            row.fault
                .map_or_else(|| row.note.to_string(), |f| f.describe())
        );
        let found = hit(&seen, row.indicator).unwrap_or_else(|| panic!("{label}: not raised"));
        assert_eq!(
            (found.count, found.first_packet),
            (row.count, row.first_packet),
            "{label}: count / first packet"
        );
        if row.proof == Proof::Derived {
            assert!(
                hit(&clean, row.indicator).is_none(),
                "{label}: the unfaulted capture already raises it, so the fault proves nothing"
            );
        }
        check_oracle(&row, path.to_str().expect("utf-8 path"), found);
    }
}

#[test]
fn clean_real_captures_raise_no_priority_one_or_two_indicator() {
    let clean = [
        "ts/france-tnt-pcr.ts",
        "ts/france-tnt-pcr-wrap.ts",
        "ts/aac-5-1-640k.ts",
        "ts/scte35-pcr.ts",
        BASE_PCR,
    ];
    for rel in clean {
        let Some(packets) = load(rel, "dvb-conformance real_faults") else {
            continue;
        };
        let times = timeline(&packets);
        let raised: Vec<_> = run_monitor(&packets, &times)
            .into_values()
            .filter(|(i, _)| matches!(i.priority(), Priority::First | Priority::Second))
            .map(|(i, h)| (i.name(), h.count))
            .collect();
        assert!(raised.is_empty(), "{rel}: clean capture raised {raised:?}");
    }
}
