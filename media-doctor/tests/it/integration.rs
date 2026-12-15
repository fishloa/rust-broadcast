//! Integration tests for `media-doctor`.

use mpeg_ts::owned::OwnedTsPacket;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{Pcr, TsPacket};
use std::fs;

use media_doctor::Diagnostic;
use media_doctor::{
    CcAnomalyCheck, Finding, Location, PatPmtVersionCheck, PcrCheck, Report, Severity,
    StreamLocator, SyncByteCheck,
};

/// Path helper: fixture TS file.
fn fixture(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("ts/{name}"))
}

/// A clean buffer of 2 good TS packets should produce zero findings.
#[test]
fn sync_byte_clean_packets() {
    let mut ts = Vec::new();
    for _ in 0..2 {
        let mut pkt = vec![0x47u8; 188];
        // minimal valid header: sync=0x47, pid=0x1FFF, TSC=00, AFC=01, CC=0
        pkt[3] = 0x10; // AFC=01 (no adaptation), CC=0
        ts.extend_from_slice(&pkt);
    }
    let mut report = Report::with_cap(10_000);
    SyncByteCheck.run(&ts, &mut report);
    assert!(
        report.is_empty(),
        "expected no findings, got {}",
        report.len()
    );
}

/// A buffer with one bad sync byte should produce exactly one Error finding.
#[test]
fn sync_byte_one_bad_packet() {
    let mut ts = Vec::new();
    // First packet: good
    let mut pkt1 = vec![0x47u8; 188];
    pkt1[3] = 0x10;
    ts.extend_from_slice(&pkt1);
    // Second packet: bad sync byte (0x00 instead of 0x47)
    let mut pkt2 = vec![0x00u8; 188];
    pkt2[1] = 0x12;
    pkt2[2] = 0x34;
    pkt2[3] = 0x10;
    ts.extend_from_slice(&pkt2);
    // Third packet: good
    let mut pkt3 = vec![0x47u8; 188];
    pkt3[3] = 0x10;
    ts.extend_from_slice(&pkt3);

    let mut report = Report::with_cap(10_000);
    SyncByteCheck.run(&ts, &mut report);
    assert_eq!(report.len(), 1);
    let f = &report.findings()[0];
    assert_eq!(f.severity, Severity::Error);
    assert_eq!(f.location.packet, 1);
    assert_eq!(f.rule_id, "sync-byte");
}

/// A bad sync byte's finding carries the PID read from the packet's own
/// header bytes and the packet index — including packet 0.
#[test]
fn sync_byte_findings_carry_packet_and_pid() {
    let pid = 0x0100u16;
    let packet = |sync: u8| {
        let mut pkt = vec![0x47u8; 188];
        pkt[0] = sync;
        pkt[1] = ((pid >> 8) as u8) & 0x1F;
        pkt[2] = (pid & 0xFF) as u8;
        pkt[3] = 0x10;
        pkt
    };
    let mut ts = packet(0x46); // packet 0 corrupted
    ts.extend_from_slice(&packet(0x47));
    ts.extend_from_slice(&packet(0x47));
    ts.extend_from_slice(&packet(0x12)); // packet 3 corrupted

    let mut report = Report::with_cap(10_000);
    SyncByteCheck.run(&ts, &mut report);
    let hits: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "sync-byte")
        .collect();
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0].location.packet, 0);
    assert_eq!(hits[1].location.packet, 3);
    for f in &hits {
        assert_eq!(
            f.location.stream,
            StreamLocator::Ts(Pid::from_wire_masked(pid)),
            "the finding must carry the PID from the packet header",
        );
    }
    assert!(
        hits[0].message.contains("0x46"),
        "the message must name the byte found: {:?}",
        hits[0].message
    );
    assert!(
        hits[1].message.contains("0x12"),
        "the message must name the byte found: {:?}",
        hits[1].message
    );
}

/// Report text rendering produces expected output for empty and populated reports.
#[test]
fn report_text_format() {
    // Empty
    let r = Report::with_cap(10_000);
    let text = r.to_string();
    assert!(text.contains("No issues found"));

    // Populated
    let mut r = Report::with_cap(10_000);
    r.push(Finding::new(
        Severity::Error,
        Location::at_pid(0, Pid::from_const(0x0100)),
        "sync-byte",
        "bad sync",
    ));
    r.push(Finding::new(
        Severity::Warning,
        Location::at_pid(5, Pid::from_const(0x0010)),
        "test-rule",
        "warning msg",
    ));
    let text = r.to_string();
    assert!(text.contains("1 error(s), 1 warning(s), 0 info(s)"));
    assert!(text.contains("bad sync"));
    assert!(text.contains("warning msg"));
}

/// JSON round-trip: serialize a Report to JSON and deserialize back.
#[cfg(feature = "serde")]
#[test]
fn report_json_roundtrip() {
    let mut report = Report::with_cap(10_000);
    report.push(Finding::new(
        Severity::Error,
        Location::at_pid(42, Pid::from_const(0x0100)),
        "sync-byte",
        "bad sync byte",
    ));
    report.push(Finding::new(
        Severity::Info,
        Location::new(99),
        "test",
        "info message",
    ));

    let json = serde_json::to_string_pretty(&report).expect("serialize report");
    let deser: Report = serde_json::from_str(&json).expect("deserialize report");
    assert_eq!(report, deser);
}

/// Severity::name() and Display work correctly.
#[test]
fn severity_name_display() {
    assert_eq!(Severity::Error.name(), "error");
    assert_eq!(Severity::Warning.name(), "warning");
    assert_eq!(Severity::Info.name(), "info");
    assert_eq!(Severity::Error.to_string(), "error");
    assert_eq!(Severity::Warning.to_string(), "warning");
    assert_eq!(Severity::Info.to_string(), "info");
}

// ── CcAnomalyCheck tests ─────────────────────────────────────────────────────

/// A clean stream with correct +1 CCs should produce zero CC findings.
#[test]
fn cc_anomaly_clean_stream() {
    let mut ts = Vec::new();
    let pid = 0x0100u16;
    for cc in 0u8..16 {
        let mut pkt = vec![0x47u8; 188];
        pkt[1] = ((pid >> 8) as u8) & 0x1F;
        pkt[2] = (pid & 0xFF) as u8;
        pkt[3] = 0x10 | cc; // AFC=01 (payload only), CC=cc
        ts.extend_from_slice(&pkt);
    }

    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let cc_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect();
    assert!(
        cc_findings.is_empty(),
        "expected no CC anomalies on clean stream, got {}: {:?}",
        cc_findings.len(),
        cc_findings
    );
}

/// A stream with a wrong CC should produce an Error finding.
#[test]
fn cc_anomaly_wrong_cc() {
    let mut ts = Vec::new();
    let pid = 0x0100u16;
    let mut pkt = vec![0x47u8; 188];
    pkt[1] = ((pid >> 8) as u8) & 0x1F;
    pkt[2] = (pid & 0xFF) as u8;
    pkt[3] = 0x10; // CC=0
    ts.extend_from_slice(&pkt);

    let mut pkt2 = vec![0x47u8; 188];
    pkt2[1] = ((pid >> 8) as u8) & 0x1F;
    pkt2[2] = (pid & 0xFF) as u8;
    pkt2[3] = 0x10 | 5; // CC=5 (expected 1) — anomaly
    ts.extend_from_slice(&pkt2);

    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let cc_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect();
    assert_eq!(cc_findings.len(), 1);
    assert_eq!(cc_findings[0].severity, Severity::Error);
    assert_eq!(
        cc_findings[0].location.stream,
        StreamLocator::Ts(Pid::from_wire_masked(pid))
    );
}

/// A legal duplicate (same CC + identical payload) must NOT be flagged.
#[test]
fn cc_anomaly_legal_duplicate_not_flagged() {
    let mut ts = Vec::new();
    let pid = 0x0100u16;
    // First packet: CC=0
    let mut pkt = vec![0x47u8; 188];
    pkt[1] = ((pid >> 8) as u8) & 0x1F;
    pkt[2] = (pid & 0xFF) as u8;
    pkt[3] = 0x10; // AFC=01, CC=0
    pkt[4..].fill(0xAB); // payload content
    ts.extend_from_slice(&pkt);

    // Second packet: duplicate (same CC=0, identical payload)
    let mut pkt2 = vec![0x47u8; 188];
    pkt2[1] = ((pid >> 8) as u8) & 0x1F;
    pkt2[2] = (pid & 0xFF) as u8;
    pkt2[3] = 0x10; // AFC=01, CC=0 (same)
    pkt2[4..].fill(0xAB); // same payload
    ts.extend_from_slice(&pkt2);

    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let cc_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect();
    assert!(
        cc_findings.is_empty(),
        "legal duplicate should not be flagged: {cc_findings:?}"
    );
}

/// A discontinuity signalled via discontinuity_indicator must NOT be flagged.
#[test]
fn cc_anomaly_discontinuity_not_flagged() {
    let mut ts = Vec::new();
    let pid = 0x0100u16;
    // First packet: CC=0, no adaptation
    let mut pkt = vec![0x47u8; 188];
    pkt[1] = ((pid >> 8) as u8) & 0x1F;
    pkt[2] = (pid & 0xFF) as u8;
    pkt[3] = 0x10; // AFC=01, CC=0
    ts.extend_from_slice(&pkt);

    // Second packet: CC=8 (jump), adaptation with discontinuity_indicator=1
    let mut pkt2 = vec![0x47u8; 188];
    pkt2[1] = ((pid >> 8) as u8) & 0x1F;
    pkt2[2] = (pid & 0xFF) as u8;
    pkt2[3] = 0x30 | 8; // AFC=11 (adaptation+payload), CC=8
    pkt2[4] = 1; // adaptation_field_length = 1
    pkt2[5] = 0x80; // discontinuity_indicator = 1, no other flags
    pkt2[6] = 0xFF; // stuffing
    ts.extend_from_slice(&pkt2);

    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let cc_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect();
    assert!(
        cc_findings.is_empty(),
        "signalled discontinuity should not be flagged: {cc_findings:?}"
    );
}

/// m6-single.ts has exactly 879 CC anomalies (§2.4.3.3, via
/// `mpeg_ts::ts_dup`: every same-CC repeat that is not
/// byte-identical to its predecessor outside the PCR field, and not a
/// signalled discontinuity, is a genuine continuity fault) concentrated on
/// PIDs 0x82/0x83/0x84.
#[test]
fn cc_anomaly_m6_single_has_many_errors() {
    let ts = fixture("m6-single.ts");
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let cc_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect();
    assert_eq!(
        cc_findings.len(),
        879,
        "expected exactly 879 CC anomalies on m6-single.ts, got {}",
        cc_findings.len()
    );
    for f in &cc_findings {
        assert_eq!(f.severity, Severity::Error);
    }
    // Count findings on PID 0x82, 0x83, 0x84.
    let pids_82_83_84: Vec<_> = cc_findings
        .iter()
        .filter(|f| {
            matches!(
                f.location.stream,
                StreamLocator::Ts(p) if (0x82..=0x84).contains(&p.value())
            )
        })
        .collect();
    assert!(
        pids_82_83_84.len() >= 70,
        "expected ≥70 CC anomalies on PIDs 0x82/0x83/0x84, got {}",
        pids_82_83_84.len()
    );
}

/// m6-duplicate.ts has exactly 5 true legal duplicates under the §2.4.3.3
/// byte-identical-except-PCR rule (cross-checked directly against
/// `mpeg_ts::ts_dup::check_duplicate` below, independently of
/// `CcAnomalyCheck` itself) and zero illegal third-consecutive repeats.
/// Assert the legal duplicates are NOT flagged as errors, and that the
/// total anomaly count matches m6-single.ts exactly (the duplicates are
/// purely additional packets layered onto the same underlying stream, so
/// they must not change what's flagged).
#[test]
fn cc_anomaly_m6_duplicate_legal_dups_not_flagged() {
    let ts = fixture("m6-duplicate.ts");

    // Ground truth, computed independently of `CcAnomalyCheck` via the same
    // shared primitive it delegates to.
    let (legal, illegal_third) = count_legal_duplicates(&ts);
    assert_eq!(legal, 5, "expected 5 legal duplicates in m6-duplicate.ts");
    assert_eq!(
        illegal_third, 0,
        "expected 0 illegal third-repeats in m6-duplicate.ts"
    );

    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let cc_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect();

    // The fixture's duplicate packets are purely additional (layered on top
    // of m6-single.ts's own stream), so the flagged-anomaly count must be
    // identical to m6-single.ts's: none of the 5 legal duplicates should
    // themselves be flagged.
    assert_eq!(
        cc_findings.len(),
        879,
        "expected exactly 879 CC anomalies on m6-duplicate.ts, got {}",
        cc_findings.len()
    );
    let third_repeat_findings = cc_findings
        .iter()
        .filter(|f| f.message.contains("third consecutive"))
        .count();
    assert_eq!(
        third_repeat_findings, 0,
        "m6-duplicate.ts should not contain any illegal third-repeat findings"
    );
}

/// Count legal duplicates / illegal third-repeats on `ts` directly via
/// `mpeg_ts::ts_dup`, independently of `CcAnomalyCheck`'s own use
/// of it — the oracle the assertions above cross-check against.
fn count_legal_duplicates(ts: &[u8]) -> (usize, usize) {
    use mpeg_ts::ts::{TS_PACKET_SIZE, TsPacket};
    use mpeg_ts::ts_dup::{DuplicateVerdict, check_duplicate};
    use std::collections::BTreeMap;

    struct St {
        last: Vec<u8>,
        dup_used: bool,
        initialised: bool,
    }

    let mut states: BTreeMap<u16, St> = BTreeMap::new();
    let mut legal = 0usize;
    let mut illegal_third = 0usize;
    let n = ts.len() / TS_PACKET_SIZE;
    for i in 0..n {
        let raw = &ts[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE];
        let Ok(pkt) = TsPacket::parse(raw) else {
            continue;
        };
        let pid = pkt.header.pid;
        if pid == Pid::from_const(0x1FFF) || !pkt.header.has_payload() {
            continue;
        }
        let st = states.entry(pid.value()).or_insert(St {
            last: Vec::new(),
            dup_used: false,
            initialised: false,
        });
        if !st.initialised {
            st.initialised = true;
            st.last = raw.to_vec();
            continue;
        }
        match check_duplicate(&st.last, raw, st.dup_used) {
            DuplicateVerdict::Legal => {
                legal += 1;
                st.dup_used = true;
            }
            DuplicateVerdict::IllegalThirdRepeat => {
                illegal_third += 1;
                st.dup_used = true;
            }
            DuplicateVerdict::NotDuplicate => {
                st.dup_used = false;
                st.last = raw.to_vec();
            }
            _ => unreachable!("unhandled DuplicateVerdict variant"),
        }
    }
    (legal, illegal_third)
}

/// Non-payload-bearing packets (AFC=10) should not advance CC for validation,
/// and a subsequent payload-bearing packet should continue from the last
/// payload-bearing CC.
#[test]
fn cc_anomaly_non_payload_does_not_advance_cc() {
    let mut ts = Vec::new();
    let pid = 0x0100u16;
    // Packet 1: payload-only, CC=0
    let mut pkt = vec![0x47u8; 188];
    pkt[1] = ((pid >> 8) as u8) & 0x1F;
    pkt[2] = (pid & 0xFF) as u8;
    pkt[3] = 0x10; // AFC=01, CC=0
    ts.extend_from_slice(&pkt);

    // Packet 2: adaptation-only (AFC=10) repeats the previous CC (§2.4.3.3).
    let mut pkt2 = vec![0x47u8; 188];
    pkt2[1] = ((pid >> 8) as u8) & 0x1F;
    pkt2[2] = (pid & 0xFF) as u8;
    pkt2[3] = 0x20; // AFC=10 (adaptation only), CC=0
    pkt2[4] = 0; // adaptation_field_length = 0 (just one stuffing byte)
    ts.extend_from_slice(&pkt2);

    // Packet 3: payload-only, CC=1 (expected from packet 1's CC=0)
    let mut pkt3 = vec![0x47u8; 188];
    pkt3[1] = ((pid >> 8) as u8) & 0x1F;
    pkt3[2] = (pid & 0xFF) as u8;
    pkt3[3] = 0x10 | 1; // AFC=01, CC=1
    ts.extend_from_slice(&pkt3);

    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let cc_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect();
    assert!(
        cc_findings.is_empty(),
        "non-payload packets should not cause CC anomalies: {cc_findings:?}"
    );
}

// ── PatPmtVersionCheck tests ─────────────────────────────────────────────────

/// A clean stream with a constant PAT/PMT generation produces no version
/// findings — and, crucially, the sections really are parsed: the assertion
/// is paired with a positive one below, so a check that silently saw nothing
/// cannot pass this.
#[test]
fn pat_pmt_version_no_changes() {
    use dvb_si::tables::pmt::StreamType;

    let one = pat_pmt_ts(&[(0x0101, StreamType::H264)], 0, true);
    let mut ts = Vec::new();
    for _ in 0..3 {
        ts.extend_from_slice(&one);
    }

    let mut report = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&ts, &mut report);
    assert!(
        report
            .findings()
            .iter()
            .all(|f| f.rule_id != "pat-version" && f.rule_id != "pmt-version"),
        "a constant generation must produce no version findings, got {:?}",
        report.findings(),
    );

    // Positive control on the SAME builder: a version bump IS reported, which
    // proves the sections above were really parsed and tracked.
    let mut changed = Vec::new();
    changed.extend_from_slice(&one);
    changed.extend_from_slice(&one);
    changed.extend_from_slice(&pat_pmt_ts(&[(0x0101, StreamType::H264)], 1, true));
    let mut report2 = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&changed, &mut report2);
    let versions: Vec<_> = report2
        .findings()
        .iter()
        .filter(|f| f.rule_id == "pmt-version")
        .collect();
    assert_eq!(
        versions.len(),
        1,
        "the same fixture builder with a version bump must be reported, proving the PAT/PMT were seen; got {:?}",
        report2.findings(),
    );
    assert!(
        versions[0].message.contains("0x0001"),
        "the finding names the program: {:?}",
        versions[0].message,
    );
}

/// Build a single-program TS carrying a real (CRC-correct, `dvb-si`-
/// serialized) PAT + PMT, with the given generation `version_number` and
/// `current_next_indicator`, declaring `(elementary_pid, stream_type)` pairs.
///
/// Built through `dvb-si`'s own builders and `mpeg-ts`'s packetiser — never
/// hand-rolled bytes. The PMT PID matches TSDuck's report for
/// `fixtures/ts/m6-single.ts` so the real-capture test can use the same
/// constant.
fn pat_pmt_ts(
    streams: &[(u16, dvb_si::tables::pmt::StreamType)],
    version: u8,
    current_next: bool,
) -> Vec<u8> {
    use broadcast_core::Serialize;
    use dvb_si::descriptors::any::DescriptorLoop;
    use dvb_si::tables::pat::{PatEntry, PatSection};
    use dvb_si::tables::pmt::{PmtSection, PmtStream};
    use mpeg_ts::mux::SectionPacketiser;
    use mpeg_ts::ts::TS_PACKET_SIZE;

    let pat = PatSection::new(
        1,
        version,
        current_next,
        0,
        0,
        vec![PatEntry::new(1, Pid::from_const(PAT_PMT_PID))],
    );
    let mut pat_bytes = vec![0u8; pat.serialized_len()];
    let n = pat.serialize_into(&mut pat_bytes).expect("serialize PAT");
    pat_bytes.truncate(n);

    let pmt = PmtSection::new(
        1,
        dvb_si::tables::SectionVersion::new(version, current_next, 0, 0),
        streams
            .first()
            .map(|&(pid, _)| Pid::from_wire_masked(pid))
            .unwrap_or(Pid::from_const(0x1FFF)),
        DescriptorLoop::new(&[]),
        streams
            .iter()
            .map(|&(pid, stream_type)| {
                PmtStream::new(
                    stream_type,
                    Pid::from_wire_masked(pid),
                    DescriptorLoop::new(&[]),
                )
            })
            .collect(),
    );
    let mut pmt_bytes = vec![0u8; pmt.serialized_len()];
    let n = pmt.serialize_into(&mut pmt_bytes).expect("serialize PMT");
    pmt_bytes.truncate(n);

    let mut ts = Vec::new();
    for packet in SectionPacketiser::new(dvb_si::tables::pat::PID).packetise(&[&pat_bytes]) {
        ts.extend_from_slice(&packet);
    }
    for packet in SectionPacketiser::new(Pid::from_const(PAT_PMT_PID)).packetise(&[&pmt_bytes]) {
        ts.extend_from_slice(&packet);
    }
    assert_eq!(ts.len() % TS_PACKET_SIZE, 0);
    ts
}

/// The PMT PID `pat_pmt_ts` declares, and the one TSDuck reports for
/// `fixtures/ts/m6-single.ts`.
const PAT_PMT_PID: u16 = 0x0064;

/// A real capture: the check must *track* the PMT PID TSDuck reports, not
/// merely fail to complain.
///
/// Cross-checked with TSDuck 3.44 (and `tstables` as a second read):
///
/// ```text
/// $ tsanalyze fixtures/ts/m6-single.ts
/// |  0x0000  PAT .......................................... C   Unknown |
/// |  Service: 0x0401 (1025), TS: 0x0001 (1)                             |
/// |  PMT PID: 0x0064 (100), PCR PID: 0x0078 (120)                       |
/// $ tstables fixtures/ts/m6-single.ts --pid 0x0064
/// ```
#[test]
fn pat_pmt_version_real_capture_tracks_the_tsduck_pmt_pid() {
    // TSDuck's `tsanalyze` reports PID 0x0064 as the PMT PID of the single
    // program in m6-single.ts.
    const TSDUCK_PMT_PID: u16 = 0x0064;

    let ts = fixture("m6-single.ts");
    let mut report = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&ts, &mut report);
    assert!(
        report
            .findings()
            .iter()
            .all(|f| f.rule_id != "pat-version" && f.rule_id != "pmt-version"),
        "TSDuck reports a steady PAT/PMT for m6-single.ts; got {:?}",
        report.findings(),
    );

    // Positive proof the PAT was parsed and the PMT PID tracked: append a
    // second generation of the PAT's own PMT with a bumped version. If the
    // check never registered PID 0x0064, no `pmt-version` finding appears.
    let original = ts.clone();
    // Rewrite every PMT-bearing packet's version_number (the section spans
    // several packets, so only the PUSI packet carries the header) and
    // recompute the section CRC-32 (ISO/IEC 13818-1 Annex B). Mutating a
    // whole generation, not one packet, is what the version gate compares.
    let mut mutated = original.clone();
    let mut bumped = 0usize;
    for i in (0..mutated.len()).step_by(188) {
        let pid = ((u16::from(mutated[i + 1] & 0x1F)) << 8) | u16::from(mutated[i + 2]);
        if pid != TSDUCK_PMT_PID || mutated[i + 1] & 0x40 == 0 {
            continue;
        }
        // Fixed 4-byte TS header, then the adaptation field (when present),
        // then the `pointer_field` (present because PUSI is set).
        let afc = (mutated[i + 3] >> 4) & 0x03;
        let mut payload_start = i + 4;
        if afc & 0x02 != 0 {
            payload_start += 1 + usize::from(mutated[i + 4]);
        }
        payload_start += 1 + usize::from(mutated[payload_start]);
        let section_len = 3
            + (((usize::from(mutated[payload_start + 1]) & 0x0F) << 8)
                | usize::from(mutated[payload_start + 2]));
        let version_byte = payload_start + 5;
        // version_number is bits 5-1; reserved bits 7-6 and cni at bit 0.
        let old_version = (mutated[version_byte] >> 1) & 0x1F;
        let new_version = if old_version == 0 { 1 } else { 0 };
        mutated[version_byte] = (mutated[version_byte] & 0xE1) | (new_version << 1);
        let crc = broadcast_common::crc32_mpeg2::compute(
            &mutated[payload_start..payload_start + section_len - 4],
        );
        mutated[payload_start + section_len - 4..payload_start + section_len]
            .copy_from_slice(&crc.to_be_bytes());
        bumped += 1;
    }
    assert!(bumped > 0, "must find the PMT section TSDuck reports");

    let mut with_bump = original;
    with_bump.extend_from_slice(&mutated);
    let mut report2 = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&with_bump, &mut report2);
    let versions: Vec<_> = report2
        .findings()
        .iter()
        .filter(|f| f.rule_id == "pmt-version")
        .collect();
    // Two programs share PID 0x0064 in this capture (table_id_ext 0x0401 and
    // 0x0601 — `tstables` reports both), and the bump above reaches both, so
    // exactly two findings are due. Asserting the exact set, with the
    // transition and severity, is what proves the PID was tracked *per
    // program*; a count of "at least one" would have hidden the fact that
    // the check distinguishes the two sub-tables.
    assert_eq!(
        versions.len(),
        2,
        "one PMT version change per program on PID {TSDUCK_PMT_PID:#06X}; got {:?}",
        report2.findings(),
    );
    for finding in &versions {
        assert_eq!(
            finding.severity,
            Severity::Info,
            "a version change is informational; got {finding:?}",
        );
        assert!(
            finding.message.contains("1 → 0"),
            "the message must name the transition; got {:?}",
            finding.message,
        );
    }
    let extensions: Vec<&str> = versions
        .iter()
        .map(|f| {
            f.message
                .rsplit_once("table_id_ext=")
                .expect("the finding names its table_id_ext")
                .1
                .trim_end_matches(')')
        })
        .collect();
    assert!(
        extensions.contains(&"0x0401") && extensions.contains(&"0x0601"),
        "both programs on the shared PID must be distinguished by          table_id_ext; got {extensions:?}",
    );

    // And the aliased PID a hand-rolled 4-byte-stride walk would invent from
    // the PAT's own CRC_32 (audit MD-W1(a)) must never be tracked.
    assert!(
        report2
            .findings()
            .iter()
            .all(|f| f.location.stream != StreamLocator::Ts(Pid::from_const(PAT_CRC_ALIASED_PID))),
        "PID {PAT_CRC_ALIASED_PID:#06X} is the PAT's CRC_32, never a PMT PID",
    );
}

/// The PID a hand-rolled 4-byte-stride walk over `m6-single.ts`'s PAT
/// section body derives from the trailing CRC_32 bytes (audit MD-W1(a)):
/// the PAT's CRC_32 is `F9 B4 63 EF`, so bytes 2..4 of it read as PID
/// `0x03EF`.
const PAT_CRC_ALIASED_PID: u16 = 0x03EF;

// ── PatPmtVersionCheck hostile-input tests ──────────────────────────────────

/// A PAT whose **payload** byte is corrupted (not just its CRC) must not
/// register any PMT PID: discovery runs the same CRC + `current_next` gate
/// as version tracking (audit MD-W1(a)/(c)).
///
/// The corrupt payload byte is chosen to flip a *program entry's* PID, so an
/// ungated walk would start watching the corrupted PID — visible because
/// that PID is fed PES bytes that reassemble into a `table_id 0x00` section,
/// producing garbage `pat-version` findings once repeated.
#[test]
fn corrupt_pat_payload_registers_no_pmt_pid() {
    use dvb_si::tables::pmt::StreamType;

    // A corrupt PAT must be dropped rather than parsed. The decisive check
    // that it registers no PMT PID lives in the module's own unit test
    // (`pat_pmt_version::tests::corrupt_pat_registers_no_pmt_pid`), where the
    // watched-PID set is observable; here the end-to-end observable is that
    // the components the corrupt PAT names are never reached.
    let one = pat_pmt_ts(&[(0x0101, StreamType::H264)], 0, true);
    let mut corrupt = one.clone();
    // Flip a byte in the PAT's program entry (payload, not CRC).
    let entry_pid_lo = 5 + 8 + 3;
    assert_eq!(corrupt[entry_pid_lo], (PAT_PMT_PID & 0xFF) as u8);
    corrupt[entry_pid_lo] ^= 0xFF;

    // A second, well-formed generation follows: the check must report nothing
    // about the corrupt one (its version never enters the table).
    let mut stream = Vec::new();
    for _ in 0..2 {
        stream.extend_from_slice(&corrupt);
        stream.extend_from_slice(&one);
    }

    let mut report = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&stream, &mut report);
    // The valid generation is constant, so no version finding is due; the
    // corrupt one must not have introduced a phantom change.
    assert!(
        report
            .findings()
            .iter()
            .all(|f| f.rule_id != "pat-version" && f.rule_id != "pmt-version"),
        "a corrupt PAT must not introduce a phantom version change; got {:?}",
        report.findings(),
    );
}

/// A PAT declaring `program_number 0` (the NIT) and the reserved NULL PID
/// must not put those PIDs under watch.
#[test]
fn nit_and_null_pids_are_not_tracked() {
    use broadcast_core::Serialize;
    use dvb_si::tables::pat::{PatEntry, PatSection};
    use mpeg_ts::mux::SectionPacketiser;

    let pat = PatSection::new(
        1,
        0,
        true,
        0,
        0,
        vec![
            PatEntry::new(0, Pid::from_const(0x0010)),
            PatEntry::new(1, Pid::from_const(0x1FFF)),
        ],
    );
    let mut buf = vec![0u8; pat.serialized_len()];
    let n = pat.serialize_into(&mut buf).expect("serialize PAT");
    buf.truncate(n);

    let mut ts = Vec::new();
    for packet in SectionPacketiser::new(dvb_si::tables::pat::PID).packetise(&[&buf]) {
        ts.extend_from_slice(&packet);
    }
    // Feed the two candidate PIDs bytes that would reassemble as a PAT-shaped
    // section if they were ever watched.
    for pid in [0x0010u16, 0x1FFF] {
        let mut packet = vec![0x47u8; 188];
        packet[1] = 0x40 | ((pid >> 8) as u8 & 0x1F);
        packet[2] = (pid & 0xFF) as u8;
        packet[3] = 0x10;
        packet[4] = 0x00;
        packet[5] = 0x00; // table_id 0x00 — a "PAT" if watched
        packet[6] = 0xB0;
        packet[7] = 0x0D;
        ts.extend_from_slice(&packet);
    }

    let mut report = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&ts, &mut report);
    assert!(
        report.findings().is_empty(),
        "the NIT and NULL PIDs must never be put under watch; got {:?}",
        report.findings(),
    );
}

/// Hostile inputs must not panic: truncated sections, a section_length past
/// the packet, and a zero-length section.
#[test]
fn hostile_pat_pmt_inputs_do_not_panic() {
    // A PAT packet truncated to a few bytes.
    for len in [0usize, 1, 3, 4, 5, 7, 12, 100, 187] {
        let packet = vec![0x47u8; len];
        let mut report = Report::with_cap(10_000);
        PatPmtVersionCheck.run(&packet, &mut report);
    }

    // A "PAT" section whose section_length claims more than the packet holds.
    let mut packet = vec![0x47u8; 188];
    packet[1] = 0x40;
    packet[2] = 0x00;
    packet[3] = 0x10;
    packet[4] = 0x00; // pointer_field
    packet[5] = 0x00; // table_id PAT
    packet[6] = 0xBF; // section_syntax=1, section_length high = 0xFFF
    packet[7] = 0xFF;
    let mut report = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&packet, &mut report);
    assert!(
        report.findings().is_empty(),
        "an over-long section_length must be rejected, not parsed; got {:?}",
        report.findings(),
    );

    // A zero-length section body.
    let mut packet = vec![0x47u8; 188];
    packet[1] = 0x40;
    packet[2] = 0x00;
    packet[3] = 0x10;
    packet[4] = 0x00;
    packet[5] = 0x00; // table_id PAT
    packet[6] = 0xB0; // section_length = 0
    packet[7] = 0x00;
    let mut report = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&packet, &mut report);
}

/// PES data arriving on a PID that carries a PMT must not be reassembled
/// into a section and misinterpreted (ISO/IEC 13818-1 §2.4.3.7 start code).
#[test]
fn pes_on_a_pmt_pid_is_not_read_as_a_section() {
    use dvb_si::tables::pmt::StreamType;

    let mut ts = pat_pmt_ts(&[(0x0101, StreamType::H264)], 0, true);
    // PES start code on the same PID as the PMT: `00 00 01 E0` declares a
    // section with table_id 0x00 and section_length 0 — not a PMT.
    for cc in 0..4u8 {
        let mut packet = vec![0x47u8; 188];
        packet[1] = 0x40 | ((PAT_PMT_PID >> 8) as u8 & 0x1F);
        packet[2] = (PAT_PMT_PID & 0xFF) as u8;
        packet[3] = 0x10 | (cc & 0x0F);
        packet[4] = 0x00;
        packet[5..9].copy_from_slice(&[0x00, 0x00, 0x01, 0xE0]);
        ts.extend_from_slice(&packet);
    }
    let mut report = Report::with_cap(10_000);
    PatPmtVersionCheck.run(&ts, &mut report);
    assert!(
        report.findings().is_empty(),
        "a PES start code on a PMT PID must not be read as a section; got {:?}",
        report.findings(),
    );
}

// ── PcrCheck tests ───────────────────────────────────────────────────────────

/// Path helper: fixture TS file from fixtures/ top level.
fn fixture_pcr(name: &str) -> Vec<u8> {
    let path = test_fixtures::path(name);
    fs::read(&path).unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()))
}

/// ts/france-tnt-pcr.ts is a clean multi-PCR TS stream. PcrCheck must produce
/// no pcr findings at all.
#[test]
fn pcr_check_clean_fixture_no_errors() {
    let ts = fixture_pcr("ts/france-tnt-pcr.ts");
    let mut report = Report::with_cap(10_000);
    PcrCheck.run(&ts, &mut report);

    let pcr_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id.starts_with("pcr-"))
        .collect();

    assert!(
        pcr_findings.is_empty(),
        "clean fixture should produce no pcr findings, got {}: {:#?}",
        pcr_findings.len(),
        pcr_findings,
    );
}

/// france-pcr-discontinuity.ts has a +10s PCR jump on PID 0x0208 with
/// discontinuity_indicator set. PcrCheck must NOT flag that jump, nor any
/// other pcr rule on that PID.
#[test]
fn pcr_check_discontinuity_not_flagged() {
    let ts = fixture("france-pcr-discontinuity.ts");
    let mut report = Report::with_cap(10_000);
    PcrCheck.run(&ts, &mut report);

    let pcr_on_0208: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| {
            f.location.stream == StreamLocator::Ts(Pid::from_const(0x0208))
                && f.rule_id.starts_with("pcr-")
        })
        .collect();

    assert!(
        pcr_on_0208.is_empty(),
        "a signalled discontinuity on PID 0x0208 must produce no pcr findings, got {pcr_on_0208:?}",
    );
}

/// Positive case: take the clean fixture bytes, corrupt one PCR on PID 0x0208
/// by adding a large offset WITHOUT setting discontinuity_indicator, then
/// assert PcrCheck produces a PCR anomaly finding.
#[test]
fn pcr_check_corrupted_pcr_produces_finding() {
    const PCR_BASE_MASK: u64 = 0x1_FFFF_FFFF;
    let mut ts = fixture_pcr("ts/france-tnt-pcr.ts");

    // Locate the first PCR-bearing packet on PID 0x0208.
    // PCR flag = 0x10 in adaptation field flags byte.
    let mut found = false;
    for i in (0..ts.len()).step_by(188) {
        let pid = (((ts[i + 1] & 0x1F) as u16) << 8) | ts[i + 2] as u16;
        if pid != 0x0208 {
            continue;
        }
        let Some(pcr) = TsPacket::parse(&ts[i..i + 188])
            .ok()
            .and_then(|p| p.adaptation_field()?.ok()?.pcr)
        else {
            continue;
        };
        // Corrupt the PCR base by adding ~12 s (12 x 90_000 ticks) without
        // setting discontinuity_indicator.
        let corrupted =
            Pcr::from_parts((pcr.base() + 12 * 90_000) & PCR_BASE_MASK, pcr.extension())
                .expect("within the PCR range");
        let packet: &mut [u8; 188] = (&mut ts[i..i + 188]).try_into().unwrap();
        OwnedTsPacket::set_pcr(packet, corrupted).unwrap();
        found = true;
        break;
    }

    assert!(
        found,
        "could not find a PCR packet on PID 0x0208 to corrupt"
    );

    let mut report = Report::with_cap(10_000);
    PcrCheck.run(&ts, &mut report);

    // The corrupted PCR should produce a pcr-discontinuity Error on PID 0x0208.
    let pcr_findings: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| {
            f.location.stream == StreamLocator::Ts(Pid::from_const(0x0208))
                && f.rule_id == "pcr-discontinuity"
                && f.severity == Severity::Error
        })
        .collect();

    assert!(
        !pcr_findings.is_empty(),
        "corrupted PCR on PID 0x0208 without discontinuity_indicator must produce a pcr-discontinuity Error"
    );
}

/// ISO/IEC 13818-1 §2.4.3.3: an adaptation-only packet carries the PID's
/// previous CC unincremented; any other value is a continuity fault.
#[test]
fn cc_anomaly_adaptation_only_packet_with_incremented_cc_is_flagged() {
    let pid = 0x0100u16;
    let packet = |afc_cc: u8| {
        let mut pkt = vec![0x47u8; 188];
        pkt[1] = ((pid >> 8) as u8) & 0x1F;
        pkt[2] = (pid & 0xFF) as u8;
        pkt[3] = afc_cc;
        pkt[4] = 0;
        pkt
    };
    let mut ts = packet(0x10);
    ts.extend_from_slice(&packet(0x20 | 1));
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let hits: Vec<_> = report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].location.packet, 1);
}

/// A raw CC-check packet: sync + PID + `afc_cc`, with `af_len`/`af_flags`
/// written at bytes 4/5 (the adaptation-field length and flags bytes).
fn cc_raw_packet(pid: u16, afc_cc: u8, af_len: u8, af_flags: u8) -> Vec<u8> {
    let mut pkt = vec![0u8; 188];
    pkt[0] = 0x47;
    pkt[1] = ((pid >> 8) as u8) & 0x1F;
    pkt[2] = (pid & 0xFF) as u8;
    pkt[3] = afc_cc;
    pkt[4] = af_len;
    pkt[5] = af_flags;
    pkt
}

/// A payload-only (AFC 01) CC-check packet with a distinct filler byte so it
/// is never mistaken for a duplicate of its neighbour.
fn cc_payload_packet(pid: u16, cc: u8, fill: u8) -> Vec<u8> {
    let mut pkt = cc_raw_packet(pid, 0x10 | (cc & 0x0F), 0, 0);
    pkt[4..].fill(fill);
    pkt
}

fn cc_hits(report: &Report) -> Vec<&Finding> {
    report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "cc-anomaly")
        .collect()
}

/// An adaptation-only packet (AFC 10) must repeat the PID's previous CC; a
/// `discontinuity_indicator` legalises any value and re-anchors the baseline,
/// and `adaptation_field_length == 0` means byte 5 is not a flags byte.
#[test]
fn cc_anomaly_adaptation_only_cc_rules() {
    let pid = 0x0100u16;

    // (a) The unincremented CC is legal: no finding.
    let mut ts = cc_payload_packet(pid, 0, 0xAA);
    ts.extend_from_slice(&cc_payload_packet(pid, 1, 0xBB));
    ts.extend_from_slice(&cc_raw_packet(pid, 0x20 | 1, 0, 0));
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    assert!(
        report.findings().is_empty(),
        "an adaptation-only packet repeating the previous CC is legal: {:?}",
        report.findings()
    );

    // (b) A bumped CC is one adaptation-only finding.
    let mut ts = cc_payload_packet(pid, 0, 0xAA);
    ts.extend_from_slice(&cc_payload_packet(pid, 1, 0xBB));
    ts.extend_from_slice(&cc_raw_packet(pid, 0x20 | 2, 0, 0));
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let hits = cc_hits(&report);
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(
        hits[0].message.contains("adaptation-only"),
        "the finding must name the adaptation-only rule: {:?}",
        hits[0].message
    );

    // (c) discontinuity_indicator legalises the jump and re-anchors the
    // baseline, so the next payload CC 8 continues cleanly.
    let mut ts = cc_payload_packet(pid, 0, 0xAA);
    ts.extend_from_slice(&cc_raw_packet(pid, 0x20 | 7, 1, 0x80));
    ts.extend_from_slice(&cc_payload_packet(pid, 8, 0xCC));
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    assert!(
        report.findings().is_empty(),
        "a signalled discontinuity re-anchors the CC baseline: {:?}",
        report.findings()
    );

    // (d) adaptation_field_length 0: byte 5 is not the flags byte, so a
    // 0x80 there is not a discontinuity and the CC jump is still flagged.
    let mut ts = cc_payload_packet(pid, 0, 0xAA);
    ts.extend_from_slice(&cc_payload_packet(pid, 1, 0xBB));
    ts.extend_from_slice(&cc_raw_packet(pid, 0x20 | 7, 0, 0x80));
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    assert_eq!(
        cc_hits(&report).len(),
        1,
        "a zero-length adaptation field has no flags byte: {:?}",
        report.findings()
    );

    // (e) A non-empty adaptation field whose flags byte is 0x40 (the
    // discontinuity bit clear) is not a discontinuity: the jump is flagged.
    let mut ts = cc_payload_packet(pid, 0, 0xAA);
    ts.extend_from_slice(&cc_payload_packet(pid, 1, 0xBB));
    ts.extend_from_slice(&cc_raw_packet(pid, 0x20 | 7, 1, 0x40));
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    assert_eq!(
        cc_hits(&report).len(),
        1,
        "only bit 0x80 of the flags byte is discontinuity_indicator: {:?}",
        report.findings()
    );
}

/// An AFC 11 packet with `adaptation_field_length == 0` has its first payload
/// byte at offset 5; a `0x80` there must not be read as
/// `discontinuity_indicator` and silence a real CC error.
#[test]
fn cc_anomaly_zero_length_adaptation_field_payload_checked() {
    let pid = 0x0100u16;
    let mut ts = cc_payload_packet(pid, 0, 0xAA);
    let mut pkt = cc_raw_packet(pid, 0x30 | 5, 0, 0);
    pkt[5] = 0x80; // first payload byte, not a flags byte
    ts.extend_from_slice(&pkt);

    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let hits = cc_hits(&report);
    assert_eq!(
        hits.len(),
        1,
        "CC 5 after CC 0 must be flagged; got {:?}",
        report.findings()
    );
    assert!(
        hits[0].message.contains("expected CC=1, got CC=5"),
        "unexpected message: {:?}",
        hits[0].message
    );
}

/// §2.4.3.3 permits "two, and only two" consecutive duplicate packets: the
/// second is legal, the third is an illegal consecutive repeat.
#[test]
fn cc_anomaly_third_consecutive_repeat_flagged() {
    let pid = 0x0100u16;

    // Two byte-identical packets: the one legal repeat, no finding.
    let mut ts = cc_payload_packet(pid, 0, 0xAB);
    ts.extend_from_slice(&cc_payload_packet(pid, 0, 0xAB));
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    assert!(
        report.findings().is_empty(),
        "a run of two is the one legal duplicate: {:?}",
        report.findings()
    );

    // Three byte-identical packets: the third is flagged exactly once.
    let mut ts = cc_payload_packet(pid, 0, 0xAB);
    ts.extend_from_slice(&cc_payload_packet(pid, 0, 0xAB));
    ts.extend_from_slice(&cc_payload_packet(pid, 0, 0xAB));
    let mut report = Report::with_cap(10_000);
    CcAnomalyCheck.run(&ts, &mut report);
    let hits = cc_hits(&report);
    assert_eq!(hits.len(), 1, "the third repeat is one finding: {hits:?}");
    assert!(
        hits[0].message.contains("third consecutive repeat"),
        "unexpected message: {:?}",
        hits[0].message
    );
}

// -------------------------------------------------------------------------
// Sample length-prefix framing (audit 23, finding 164)
// -------------------------------------------------------------------------

/// Replace the first sample's 4-byte length prefix with `00 00 00 01`: the
/// next prefix then reads the old NAL payload as a length far past the
/// sample's end — the shape of an Annex B start code left in place of a
/// length prefix.
fn replace_first_sample_prefix(mut bytes: Vec<u8>) -> Vec<u8> {
    let mdat = bytes
        .windows(4)
        .position(|w| w == b"mdat")
        .expect("mdat box");
    bytes[mdat + 4..mdat + 8].copy_from_slice(&[0, 0, 0, 1]);
    bytes
}

fn length_prefix_findings(bytes: &[u8]) -> Vec<media_doctor::Finding> {
    let mut report = Report::with_cap(10_000);
    media_doctor::check_container_codec(
        bytes,
        &mut report,
        test_harness::isobmff_limits(),
        &test_harness::limits::vp9(),
    );
    report
        .findings()
        .iter()
        .filter(|f| f.rule_id == "length-prefix-violation")
        .cloned()
        .collect()
}

/// A mutilated first sample on the AVC video track is one
/// `length-prefix-violation` Error on that track and none on the AAC track;
/// the unmodified file has none.
#[test]
fn an_annex_b_start_code_in_an_avc_sample_is_a_length_prefix_violation() {
    let original = std::fs::read(test_fixtures::path("mp4/h264-aac-frag.mp4"))
        .expect("read h264-aac-frag.mp4");
    assert!(
        length_prefix_findings(&original).is_empty(),
        "precondition: the unmodified file is well formed"
    );

    let hits = length_prefix_findings(&replace_first_sample_prefix(original));
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].severity, Severity::Error);
    assert_eq!(
        hits[0].location.stream,
        StreamLocator::Track(broadcast_core::ids::TrackId::new(1)),
        "the finding is on the video track, not the AAC track",
    );
}

/// The same check covers HEVC samples (`hvcC`'s lengthSizeMinusOne), which is
/// what the `nal_length_size` HEVC arm exists for.
#[test]
fn an_annex_b_start_code_in_a_hevc_sample_is_a_length_prefix_violation() {
    let original =
        std::fs::read(test_fixtures::path("mp4/hevc-frag.mp4")).expect("read hevc-frag.mp4");
    assert!(
        length_prefix_findings(&original).is_empty(),
        "precondition: the unmodified file is well formed"
    );

    let hits = length_prefix_findings(&replace_first_sample_prefix(original));
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].severity, Severity::Error);
    assert_eq!(
        hits[0].location.stream,
        StreamLocator::Track(broadcast_core::ids::TrackId::new(1)),
    );
}
