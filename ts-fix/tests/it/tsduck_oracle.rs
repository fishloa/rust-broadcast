//! TSDuck as an independent oracle for `--regen-psi` (issue #1037).
//!
//! `ts-fix/tests/it/psi_regen.rs` validates `regen_psi`'s output with our own
//! `dvb_si::tables::pat::PatSection::parse` — the same crate whose builder
//! (`PatSection`/`SectionPacketiser`) `regen_psi` itself calls to construct
//! that output. A shared misreading of ISO/IEC 13818-1 (e.g. what
//! `continuity_counter` or `version_number` are supposed to do) would pass
//! both sides. TSDuck 3.44 (`tsanalyze`, `tsp -P tables`) is an independent
//! implementation and is used here as a genuine second opinion, exactly as
//! `media-doctor/tests/mediastreamvalidator_oracle.rs` uses Apple's own
//! `mediastreamvalidator` for HLS.
//!
//! ## Fixture: `../fixtures/ts/pat-with-nit.ts`
//!
//! None of the committed fixtures under `fixtures/ts/` carry a `network_pid`
//! entry in their PAT (checked all of them with `tsp -P tables --pid 0`).
//! Per the W4 fixture-first fallback (no independent tool authors a whole
//! *broadcast capture* with a chosen NIT PID from scratch), this fixture is
//! `fixtures/ts/h264-aac.ts` (a real, already-committed capture) transformed
//! by TSDuck's own `pat` plugin — not our code — to add a `network_pid`
//! entry:
//!
//! ```text
//! tsp -I file fixtures/ts/h264-aac.ts -P pat --nit 16 -O file ../fixtures/ts/pat-with-nit.ts
//! ```
//!
//! (TSDuck 3.44-4676.) The result is still a real capture's actual PES/PSI
//! content; only the PAT gained one entry, via TSDuck, independent of our
//! code entirely. `tsanalyze --normalized` confirms the input fixture itself
//! has `discontinuities=0`/`duplicated=0` on every PID — the checks below are
//! about what `regen_psi` produces, not a pre-existing input defect.
//!
//! ## Pre-fix verification (not part of this file)
//!
//! Run manually against the pre-fix `ops/psi_regen.rs` (`git show
//! HEAD:ts-fix/src/ops/psi_regen.rs` swapped in over the working copy, then
//! restored — no `git stash`, which is shared across concurrent sessions in
//! a worktree): `tsanalyze --normalized` on the regenerated output reported
//! `pid=0: duplicated=25` (continuity_counter stuck at 0 across all 26
//! regenerated PAT packets) and `tsp -P tables --pid 0` showed a 16-byte PAT
//! section with the `network_pid` entry gone — both exactly the bugs this
//! test now gates.

use mpeg_ts::pid::Pid;
use std::process::Command;

use ts_fix::TsFix;

/// `true` iff both TSDuck tools this file needs are on `PATH`.
fn tsduck_available() -> bool {
    Command::new("tsanalyze")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
        && Command::new("tsp")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
}

/// Skip this test cleanly, but LOUDLY: a silently-skipped oracle reads as a
/// pass, which is worse than no oracle at all (same rationale as
/// `media-doctor`'s `mediastreamvalidator_oracle.rs`).
macro_rules! skip_unless_tsduck_available {
    () => {
        if !tsduck_available() {
            eprintln!(
                "SKIP tsduck_oracle: `tsp`/`tsanalyze` not on PATH (TSDuck 3.44+; \
                 see CLAUDE.md's command list). This test is a no-op result on this \
                 host, not real coverage — install TSDuck to get the genuine check."
            );
            return;
        }
    };
}

fn fixture_path() -> String {
    test_fixtures::path("ts/pat-with-nit.ts")
        .to_string_lossy()
        .to_string()
}

/// Run the fixture through `regen_psi` and write the result to a fresh temp
/// file, returning its path. The file is not cleaned up on panic (left for
/// post-mortem inspection); it lives under the OS temp dir either way.
fn run_regen_psi_to_temp_file() -> test_fixtures::process::ScratchFile {
    let input = std::fs::read(fixture_path()).expect("pat-with-nit.ts fixture must be present");

    let mut engine = TsFix::builder()
        .regen_psi()
        .build()
        .expect("engine build must not fail");
    let mut output = Vec::with_capacity(input.len());
    for chunk in input.chunks_exact(188) {
        engine
            .push(chunk, |pkt| output.extend_from_slice(pkt))
            .expect("valid 188-byte packet");
    }
    engine.finish(|pkt| output.extend_from_slice(pkt));

    // A per-process counter, not a timestamp: parallel tests read the clock
    // within one tick (macOS reports microseconds) and collided.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let out_path = test_fixtures::process::scratch_file(
        &format!(
            "ts-fix-tsduck-oracle-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ),
        "file.ts",
    );
    std::fs::write(&out_path, &output).expect("write regen_psi output to temp file");
    out_path
}

/// Parse one `key=value` field out of a `tsanalyze --normalized` `pid:` line.
fn field(line: &str, key: &str) -> Option<i64> {
    line.split(':')
        .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
        .and_then(|v| v.parse().ok())
}

/// Run `tsanalyze --normalized <path>` and return the `pid:` line for `pid`.
fn normalized_pid_line(path: &std::path::Path, pid: Pid) -> String {
    let output = Command::new("tsanalyze")
        .arg("--normalized")
        .arg(path)
        .output()
        .expect("tsanalyze must run");
    assert!(
        output.status.success(),
        "tsanalyze failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find(|l| l.starts_with("pid:") && field(l, "pid") == Some(pid.value() as i64))
        .unwrap_or_else(|| panic!("no tsanalyze pid: line for PID {pid} in:\n{text}"))
        .to_string()
}

/// Run `tsp -P tables --pid 0 --text-output -` and return its stdout (the
/// human-readable PAT dump).
fn dump_pat_table(path: &std::path::Path) -> String {
    let output = Command::new("tsp")
        .args(["-I", "file"])
        .arg(path)
        .args(["-P", "tables", "--pid", "0", "--text-output", "/dev/stdout"])
        .args(["-O", "drop"])
        .output()
        .expect("tsp must run");
    assert!(
        output.status.success(),
        "tsp failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

/// `tsanalyze` reports zero continuity anomalies on the PAT PID after
/// `regen_psi` — the pre-fix bug (a fresh `SectionPacketiser`, so
/// `continuity_counter` restarted at 0 on every regenerated PAT packet)
/// showed up there as `duplicated=25` (TSDuck's bucket for same-PID,
/// same-CC repeats — the CC never advanced across 26 emitted PAT packets).
#[test]
fn regen_psi_pat_continuity_is_clean_per_tsanalyze() {
    skip_unless_tsduck_available!();

    let out_path = run_regen_psi_to_temp_file();
    let pat_line = normalized_pid_line(&out_path, Pid::from_const(0));

    assert_eq!(
        field(&pat_line, "discontinuities"),
        Some(0),
        "tsanalyze reported PAT continuity discontinuities: {pat_line}"
    );
    assert_eq!(
        field(&pat_line, "duplicated"),
        Some(0),
        "tsanalyze reported duplicated (stuck continuity_counter) PAT packets: {pat_line}"
    );

    let _ = std::fs::remove_file(&out_path);
}

/// `regen_psi` never touches the PMT PID's own packets, so its continuity
/// must be exactly as clean after regen as it was in the source fixture —
/// a non-regression check alongside the PAT one above.
#[test]
fn regen_psi_pmt_continuity_is_clean_per_tsanalyze() {
    skip_unless_tsduck_available!();

    const PMT_PID: Pid = Pid::from_const(4096); // fixtures/ts/h264-aac.ts's program_map_PID.
    let out_path = run_regen_psi_to_temp_file();
    let pmt_line = normalized_pid_line(&out_path, PMT_PID);

    assert_eq!(
        field(&pmt_line, "discontinuities"),
        Some(0),
        "tsanalyze reported PMT continuity discontinuities: {pmt_line}"
    );
    assert_eq!(
        field(&pmt_line, "duplicated"),
        Some(0),
        "tsanalyze reported duplicated PMT packets: {pmt_line}"
    );

    let _ = std::fs::remove_file(&out_path);
}

/// `tsp -P tables` (an independent PSI decoder) confirms the regenerated PAT
/// still carries the `network_pid` entry from the original PAT — the
/// pre-fix bug dropped it (a `rebuild_pat` that only derives entries from
/// parsed PMT sections can never emit `program_number == 0`) — alongside the
/// still-correct program entry and a stable `version_number`.
#[test]
fn regen_psi_preserves_nit_and_version_per_tsp_tables() {
    skip_unless_tsduck_available!();

    let out_path = run_regen_psi_to_temp_file();
    let dump = dump_pat_table(&out_path);

    assert!(
        dump.contains("NIT:"),
        "tsp -P tables must show a NIT entry in the regenerated PAT, got:\n{dump}"
    );
    assert!(
        dump.contains("PID:   16 (0x0010)") || dump.contains("PID: 16 (0x0010)"),
        "the regenerated NIT entry must still point at PID 0x0010, got:\n{dump}"
    );
    assert!(
        dump.contains("Program:     1 (0x0001)  PID: 4096 (0x1000)"),
        "the regenerated PAT must still list program 1 -> PMT PID 0x1000, got:\n{dump}"
    );
    // Nothing in this fixture changes the discovered mapping mid-stream, so
    // version_number must stay at its initial value (0) throughout.
    assert!(
        dump.contains("Version: 0,"),
        "version_number must stay 0 when the mapping never changes, got:\n{dump}"
    );

    let _ = std::fs::remove_file(&out_path);
}

const DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

fn split_binary_sections(binary: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 3 <= binary.len() {
        let total = 3 + ((usize::from(binary[pos + 1] & 0x0F) << 8) | usize::from(binary[pos + 2]));
        assert!(pos + total <= binary.len(), "truncated TSDuck section");
        out.push(binary[pos..pos + total].to_vec());
        pos += total;
    }
    assert_eq!(pos, binary.len(), "TSDuck binary has trailing bytes");
    out
}

fn tsduck_pat(count: usize, name: &str) -> Vec<Vec<u8>> {
    let dir = test_fixtures::process::scratch_dir(name);
    let source = dir.join("pat.xml");
    let binary = dir.join("pat.bin");
    let mut xml = String::from(
        "<tsduck>\n  <PAT version=\"0\" current=\"true\" transport_stream_id=\"0x0001\">\n",
    );
    for program in 1..=count {
        let pid = 0x1000 + program;
        xml.push_str(&format!(
            "    <service service_id=\"0x{program:04X}\" program_map_PID=\"0x{pid:04X}\"/>\n"
        ));
    }
    xml.push_str("  </PAT>\n</tsduck>\n");
    std::fs::write(&source, xml).expect("write PAT XML");
    let mut command = Command::new("tstabcomp");
    command.arg("-o").arg(&binary).arg(&source);
    let result = test_fixtures::process::output_bounded(&mut command, DEADLINE).expect("compile");
    assert!(result.status.success(), "tstabcomp failed");
    split_binary_sections(&std::fs::read(&binary).expect("read PAT binary"))
}

fn pmt_packets_for(program: u16, pid: Pid) -> Vec<[u8; 188]> {
    use broadcast_core::traits::Serialize;
    use dvb_si::descriptors::DescriptorLoop;
    use dvb_si::tables::SectionVersion;
    use dvb_si::tables::pmt::PmtSection;

    let pmt = PmtSection::new(
        program,
        SectionVersion::new(0, true, 0, 0),
        Pid::from_const(0x1FFF),
        DescriptorLoop::new(&[]),
        Vec::new(),
    )
    .try_to_bytes()
    .expect("PMT serializes");
    mpeg_ts::mux::SectionPacketiser::new(pid)
        .packetise(&[&pmt])
        .into_iter()
        .map(|packet| {
            let mut bytes = [0u8; 188];
            bytes.copy_from_slice(&packet);
            bytes
        })
        .collect()
}

fn regen_psi_output(input: &[[u8; 188]]) -> Vec<u8> {
    let mut engine = TsFix::builder().regen_psi().build().expect("engine");
    let mut output = Vec::new();
    for packet in input {
        engine
            .push(packet, |pkt| output.extend_from_slice(pkt))
            .expect("valid packet");
    }
    engine.finish(|pkt| output.extend_from_slice(pkt));
    output
}

fn tstables_sections(output: &[u8], pid: u16, name: &str) -> Vec<Vec<u8>> {
    let dir = test_fixtures::process::scratch_dir(name);
    let ts = dir.join("out.ts");
    let binary = dir.join("sections.bin");
    std::fs::write(&ts, output).expect("write TS");
    let mut command = Command::new("tstables");
    command
        .arg("--pid")
        .arg(pid.to_string())
        .arg("--all-sections")
        .arg("--binary-output")
        .arg(&binary)
        .arg(&ts);
    let result = test_fixtures::process::output_bounded(&mut command, DEADLINE).expect("tstables");
    assert!(result.status.success(), "tstables failed");
    split_binary_sections(&std::fs::read(&binary).expect("read sections"))
}

#[test]
fn tsduck_reads_the_split_pat_our_regen_emits() {
    if !test_fixtures::process::require_tool("tstabcomp", "--version", "REQUIRE_TSDUCK")
        || !test_fixtures::process::require_tool("tstables", "--version", "REQUIRE_TSDUCK")
    {
        return;
    }
    let expected = tsduck_pat(260, "ts-fix-oracle-pat");
    assert!(expected.len() > 1, "TSDuck must split a 260-program PAT");
    let mut input = Vec::new();
    for program in 1..=260u16 {
        input.extend(pmt_packets_for(program, Pid::from_const(0x1000 + program)));
    }
    let views: Vec<&[u8]> = expected.iter().map(Vec::as_slice).collect();
    for packet in mpeg_ts::mux::SectionPacketiser::new(Pid::from_const(0)).packetise(&views) {
        input.push(packet);
    }
    let output = regen_psi_output(&input);
    let seen = tstables_sections(&output, 0, "ts-fix-oracle-pat-out");
    assert_eq!(
        seen, expected,
        "TSDuck sees the exact TSDuck-compiled section set"
    );
}

#[test]
fn tsduck_sees_the_over_cap_pmt_that_ts_fix_forwards_unchanged() {
    use broadcast_core::damage::DamageKind;
    use broadcast_core::error::WireError;

    if !test_fixtures::process::require_tool("tstables", "--version", "REQUIRE_TSDUCK") {
        return;
    }
    let descriptor_bytes = 1004;
    let body_len = 5 + 2 + 2 + 5 + descriptor_bytes + 4;
    let mut section = vec![0u8; 3 + body_len];
    section[0] = dvb_si::tables::pmt::TABLE_ID;
    section[1] = 0xB0 | (body_len >> 8) as u8;
    section[2] = (body_len & 0xFF) as u8;
    section[3..5].copy_from_slice(&1u16.to_be_bytes());
    section[5] = 0xC1;
    section[8..10].copy_from_slice(&[0xE1, 0xFF]);
    section[10..12].copy_from_slice(&[0xF0, 0x00]);
    section[12..17].copy_from_slice(&[0x06, 0xE1, 0x00, 0xF3, 0xEC]);
    let crc = broadcast_common::crc32_mpeg2::compute(&section[..section.len() - 4]);
    let crc_at = section.len() - 4;
    section[crc_at..].copy_from_slice(&crc.to_be_bytes());

    let mut engine = TsFix::builder().regen_psi().build().expect("engine");
    let mut output = Vec::new();
    for packet in
        mpeg_ts::mux::SectionPacketiser::new(Pid::from_const(0x1000)).packetise(&[&section])
    {
        engine
            .push(&packet, |pkt| output.extend_from_slice(pkt))
            .expect("valid packet");
    }
    let reports = engine.take_damage();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].kind(), DamageKind::MetadataUninterpreted);
    assert!(
        reports[0].what().contains("forwarded unchanged"),
        "report must say what TSDuck will observe"
    );
    assert!(matches!(
        reports[0].cause(),
        Some(WireError::LimitExceeded(exceeded)) if exceeded.limit == 1021
    ));
    let seen = tstables_sections(&output, 0x1000, "ts-fix-oracle-pmt");
    assert_eq!(seen, vec![section], "TSDuck sees the PMT byte for byte");
}
