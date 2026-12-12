//! Real-fixture tests for `PcrCheck` — TR 101 290 PCR diagnostics on genuine
//! broadcast captures (false-positive check + discontinuity honouring).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use broadcast_common::clock33::PCR_WRAP_27MHZ;
use media_doctor::{Diagnostic, PcrCheck, Report, Severity};
use mpeg_ts::owned::OwnedTsPacket;
use mpeg_ts::ts::{Pcr, TsPacket};

fn read(rel: &str) -> Vec<u8> {
    let path = test_fixtures::path(rel);
    fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()))
}

fn pcr_errors(report: &Report) -> Vec<&media_doctor::Finding> {
    report
        .findings()
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .collect()
}

/// A clean real multi-PCR-PID broadcast capture must produce no PCR *errors*
/// (the false-positive check synthetic packets can't give).
#[test]
fn pcr_clean_real_stream_no_errors() {
    let ts = read("ts/france-tnt-pcr.ts");
    let mut report = Report::with_cap(10_000);
    PcrCheck.run(&ts, &mut report);
    let errs = pcr_errors(&report);
    assert!(
        errs.is_empty(),
        "clean ts/france-tnt-pcr.ts should yield no PCR errors, got {}: {:?}",
        errs.len(),
        errs
    );
}

/// `france-pcr-discontinuity.ts` carries a *signalled* system-time-base
/// discontinuity (discontinuity_indicator=1) + a +10s PCR jump on PID 0x208.
/// A correct PcrCheck honours the flag and does NOT raise an error — if it
/// flagged the jump this would fail (the bite).
#[test]
fn pcr_signalled_discontinuity_not_flagged() {
    let ts = read("ts/france-pcr-discontinuity.ts");
    let mut report = Report::with_cap(10_000);
    PcrCheck.run(&ts, &mut report);
    let errs = pcr_errors(&report);
    assert!(
        errs.is_empty(),
        "signalled discontinuity must not be flagged as a PCR error, got {}: {:?}",
        errs.len(),
        errs
    );
}

// -------------------------------------------------------------------------
// Issue #1112 review: 2.3b against the TR 101 290 definition
// -------------------------------------------------------------------------

/// TR 101 290 v1.4.1 Table 5.0b indicator 2.3b
/// (`PCR_discontinuity_indicator_error`), transcribed at
/// `private/specs-verified/dvb/dvb-conformance/tr_101_290.md`: the difference
/// between two consecutive PCR values is outside `0..100 ms` without the
/// `discontinuity_indicator`. 2.3a is not emitted in file mode.
const TR290_PCR_DISCONTINUITY_MS: f64 = 100.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct PcrStat {
    /// Largest forward step between consecutive PCRs, in milliseconds.
    max_forward_ms: f64,
    /// Largest backward step magnitude, in milliseconds (0 when none).
    max_backward_ms: f64,
    discontinuity_indicator_seen: bool,
    pcr_count: usize,
}

/// Run the Python oracle once over all fixtures. Its parsing shares no code
/// with this crate or with `mpeg-ts`; it is the only PCR measurement used here.
fn python_pcr_stats(fixtures: &[PathBuf]) -> Option<BTreeMap<(String, u16), PcrStat>> {
    if !test_fixtures::process::require_tool("python3", "--version", "REQUIRE_PYTHON3") {
        return None;
    }
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/tools/max_pcr_step.py");
    assert!(script.exists(), "the PCR oracle script is missing");
    let output = std::process::Command::new("python3")
        .arg(&script)
        .args(fixtures)
        .output()
        .expect("python3 is required for the PCR oracle");
    assert!(
        output.status.success(),
        "the oracle script must exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr),
    );
    let stdout = String::from_utf8(output.stdout).expect("the oracle prints ASCII");
    let mut stats = BTreeMap::new();
    for line in stdout.lines() {
        let Some((path, rest)) = line.split_once(" pid=0x") else {
            continue;
        };
        let (pid_hex, rest) = rest
            .split_once(' ')
            .expect("pid field has a following space");
        let number = |key: &str| {
            rest.split(key)
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|s| s.parse::<f64>().ok())
                .expect("oracle prints the field")
        };
        let max_forward_ms = number("max_forward_ms=");
        let max_backward_ms = number("max_backward_ms=");
        let count = rest
            .split("pcr_n=")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<usize>().ok())
            .expect("pcr_n printed by the oracle");
        let disc = rest.contains("discontinuity_indicator_seen=yes");
        let pid = u16::from_str_radix(pid_hex, 16).expect("pid is hex");
        let key = fixture_key(PathBuf::from(path));
        stats.insert(
            (key, pid),
            PcrStat {
                max_forward_ms,
                max_backward_ms,
                discontinuity_indicator_seen: disc,
                pcr_count: count,
            },
        );
    }
    Some(stats)
}

fn fixture_key(path: PathBuf) -> String {
    let parent = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("{parent}/{name}")
}

/// Every committed `.ts` fixture in the workspace, as paths relative to
/// `CARGO_MANIFEST_DIR`.
///
/// Enumerated by walking the fixture directories rather than hard-coded, so a
/// newly committed capture is covered automatically.
fn every_ts_fixture() -> Vec<PathBuf> {
    let mut roots = vec![
        test_fixtures::root(),
        test_fixtures::root(),
        test_fixtures::root(),
        test_fixtures::root(),
    ];
    roots.retain(|p| p.exists());

    let mut found = Vec::new();
    let mut stack = roots;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "ts") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The oracle's per-fixture verdict must match `PcrCheck`'s, for every
/// committed capture:
///
/// - a `pcr-discontinuity` **Error** exactly when some PID has a forward step
///   over 100 ms or any backward step, with no `discontinuity_indicator`;
/// - and no other `pcr-*` rule: 2.3a is not emitted in file mode.
///
/// Per-fixture permission is granted only through [`ALLOWED`], each entry
/// explained. Everything else must be exactly right, in both directions — a
/// clean capture reporting an Error, and a violating capture reporting
/// nothing, are both failures.
#[test]
fn pcr_indicators_match_the_tr101290_definition_on_every_fixture() {
    let fixtures = every_ts_fixture();
    assert!(
        fixtures.len() > 40,
        "the fixture walk found only {} files — the roots are wrong and this          test would be vacuous",
        fixtures.len(),
    );

    let Some(oracle) = python_pcr_stats(&fixtures) else {
        return;
    };
    assert!(oracle.len() > 15, "the Python oracle saw too few PCR PIDs");

    let mut with_pcr = 0usize;
    let mut failures = Vec::new();

    for path in &fixtures {
        let rel = path
            .strip_prefix(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."))
            .unwrap_or(path)
            .display()
            .to_string();
        let Ok(ts) = fs::read(path) else {
            failures.push(format!("{rel}: unreadable"));
            continue;
        };

        let key = fixture_key(path.clone());
        let stats: Vec<_> = oracle
            .iter()
            .filter(|((file, _), _)| *file == key)
            .map(|((_, pid), stat)| (*pid, *stat))
            .collect();
        if stats.is_empty() {
            continue;
        }
        with_pcr += 1;

        // Oracle verdict: a signed step outside 0..100 ms without an indicator.
        assert!(stats.iter().all(|(_, stat)| stat.pcr_count > 0));
        let expect_discontinuity = stats.iter().any(|(_, s)| {
            !s.discontinuity_indicator_seen
                && (s.max_forward_ms > TR290_PCR_DISCONTINUITY_MS || s.max_backward_ms > 0.0)
        });

        let mut report = Report::with_cap(10_000);
        PcrCheck.run(&ts, &mut report);
        let got_discontinuity = report
            .findings()
            .iter()
            .any(|f| f.rule_id == "pcr-discontinuity" && f.severity == Severity::Error);
        // Every pcr rule emitted must be pcr-discontinuity; 2.3a is gone.
        let other_pcr: Vec<_> = report
            .findings()
            .iter()
            .filter(|f| f.rule_id.starts_with("pcr-") && f.rule_id != "pcr-discontinuity")
            .collect();

        let allowed = ALLOWED.iter().find(|(name, _)| *name == rel);
        let d_ok = match allowed {
            Some((_, ad)) => got_discontinuity == *ad,
            None => got_discontinuity == expect_discontinuity,
        };
        if !d_ok || !other_pcr.is_empty() {
            failures.push(format!(
                "{rel}: oracle discontinuity={expect_discontinuity},                  code discontinuity={got_discontinuity}, other pcr rules={other_pcr:?},                  stats={stats:?}",
            ));
        }
    }

    assert!(
        with_pcr > 15,
        "only {with_pcr} fixtures carry PCRs — the oracle is not looking at          enough data to be meaningful",
    );
    assert!(
        failures.is_empty(),
        "PcrCheck disagrees with the TR 101 290 definition on {} fixture(s):
{}",
        failures.len(),
        failures.join(
            "
"
        ),
    );
}

/// Fixtures whose `PcrCheck` verdict intentionally differs from the raw
/// oracle, with the reason. `(relative path, expect discontinuity)`.
const ALLOWED: &[(&str, bool)] = &[
    // `france-pcr-discontinuity.ts` sets `discontinuity_indicator` on the
    // +10 s jump itself, and the oracle only records that *some* packet on
    // the PID set the flag (it is a per-PID summary). The code decides per
    // packet, so the jump is correctly not flagged while the oracle's
    // summary says "seen". Both agree on the substance: a signalled
    // discontinuity is not an error.
    ("fixtures/ts/france-pcr-discontinuity.ts", false),
];

// -------------------------------------------------------------------------
// Synthetic cases the fixture corpus cannot express
// -------------------------------------------------------------------------

/// A real PCR value gap must still be reported. Built by replacing every
/// PCR-bearing packet between two PCRs of a clean capture with a PCR-free
/// packet on the null PID, so the surviving consecutive PCRs are genuinely
/// far apart in PCR time — not a synthetic tick offset.
#[test]
fn real_pcr_value_gap_is_still_reported() {
    let ts = read("ts/h264-aac.ts");
    const TS_PACKET_SIZE: usize = 188;

    let mut pcr_packets: Vec<usize> = Vec::new();
    for (i, packet) in ts.chunks_exact(TS_PACKET_SIZE).enumerate() {
        if (packet[3] >> 4) & 0x02 == 0 || packet[4] == 0 || packet[5] & 0x10 == 0 {
            continue;
        }
        pcr_packets.push(i);
    }
    assert!(pcr_packets.len() >= 12, "fixture must carry enough PCRs");

    let keep = [pcr_packets[0], pcr_packets[1], *pcr_packets.last().unwrap()];
    let mut out = Vec::with_capacity(ts.len());
    for (i, packet) in ts.chunks_exact(TS_PACKET_SIZE).enumerate() {
        if pcr_packets.contains(&i) && !keep.contains(&i) {
            let mut replacement = vec![0x47u8; TS_PACKET_SIZE];
            replacement[1] = 0x1F;
            replacement[2] = 0xFF;
            replacement[3] = 0x10;
            out.extend_from_slice(&replacement);
            continue;
        }
        out.extend_from_slice(packet);
    }

    let mut report = Report::with_cap(10_000);
    PcrCheck.run(&out, &mut report);
    assert!(
        report
            .findings()
            .iter()
            .any(|f| f.rule_id == "pcr-discontinuity"),
        "a real PCR value gap with no discontinuity_indicator must be \
         reported as 2.3b; got {:?}",
        report.findings(),
    );
}

/// A +600 s jump spliced into a real capture is exactly one `pcr-discontinuity`
/// finding and no other pcr rule (2.3a is not emitted in file mode).
#[test]
fn discontinuity_step_is_one_finding_and_no_other_pcr_rule() {
    const TS_PACKET_SIZE: usize = 188;
    const CLOCK_27MHZ: u64 = 27_000_000;

    let ts = read("ts/pcr-wrap.ts");
    let mut out = ts.clone();
    let packets = out.len() / TS_PACKET_SIZE;
    let midpoint = packets / 2;
    let mut shifted = 0usize;

    for i in 0..packets {
        let base = i * TS_PACKET_SIZE;
        if i < midpoint {
            continue;
        }
        let packet: &mut [u8; TS_PACKET_SIZE] =
            (&mut out[base..base + TS_PACKET_SIZE]).try_into().unwrap();
        let Some(pcr) = TsPacket::parse(packet)
            .ok()
            .and_then(|p| p.adaptation_field()?.ok()?.pcr)
        else {
            continue;
        };
        let moved = (pcr.as_27mhz() + 600 * CLOCK_27MHZ) % PCR_WRAP_27MHZ;
        OwnedTsPacket::set_pcr(
            packet,
            Pcr::from_27mhz(moved).expect("within the PCR range"),
        )
        .unwrap();
        shifted += 1;
    }
    assert!(
        shifted > 0,
        "the fixture must carry PCRs after the midpoint"
    );

    let mut report = Report::with_cap(10_000);
    PcrCheck.run(&out, &mut report);
    let discontinuity: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "pcr-discontinuity")
        .collect();
    assert_eq!(
        discontinuity.len(),
        1,
        "the +600 s step is exactly one 2.3b discontinuity; got {:?}",
        report.findings(),
    );
    assert_eq!(
        report.findings().len(),
        1,
        "one step, one finding and no other pcr rule; got {:?}",
        report.findings(),
    );
    assert_eq!(report.findings()[0].rule_id, "pcr-discontinuity");
}

/// A backward PCR step with no `discontinuity_indicator` is 2.3b: the
/// definition is "outside the range of 0...100 ms", which a negative
/// difference is.
#[test]
fn backward_pcr_step_is_a_discontinuity() {
    use mpeg_ts::Pcr;

    const CLOCK_27MHZ: u64 = 27_000_000;

    fn pcr_packet(pid: u16, ticks: u64) -> Vec<u8> {
        let mut pkt = vec![0x47u8; 188];
        pkt[1] = ((pid >> 8) as u8) & 0x1F;
        pkt[2] = (pid & 0xFF) as u8;
        pkt[3] = 0x30; // adaptation + payload
        pkt[4] = 7; // adaptation_field_length: flags + 6-byte PCR
        pkt[5] = 0x10; // PCR_flag
        pkt[6..12].copy_from_slice(
            &Pcr::from_27mhz(ticks)
                .expect("within the PCR range")
                .to_field_bytes(),
        );
        pkt
    }

    // 1.0 s -> 1.05 s (a legal 50 ms forward step) -> 0.85 s (200 ms
    // backwards). Only the backward step is a violation.
    let ts = [
        pcr_packet(0x0100, CLOCK_27MHZ),
        pcr_packet(0x0100, CLOCK_27MHZ + CLOCK_27MHZ * 5 / 100),
        pcr_packet(0x0100, CLOCK_27MHZ * 85 / 100),
    ]
    .concat();

    let mut report = Report::with_cap(10_000);
    PcrCheck.run(&ts, &mut report);
    let discontinuity: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "pcr-discontinuity")
        .collect();
    assert_eq!(
        discontinuity.len(),
        1,
        "a 200 ms backward step with no discontinuity_indicator is one 2.3b \
         error; got {:?}",
        report.findings(),
    );
    // The backward step is the third packet (index 2). Assert on *that*
    // finding, not merely on there being one: without backward-step
    // detection the modular forward distance still exceeds the limit, but it
    // is reported as a ~26.5 h forward delta rather than as a backwards jump.
    let at_backward_step = discontinuity
        .iter()
        .find(|f| f.location.packet == 2)
        .expect("a finding on the packet carrying the backward step");
    assert!(
        at_backward_step.message.contains("backwards"),
        "the finding for the backward step must say the PCR went backwards;          got {:?}",
        at_backward_step.message,
    );
}
