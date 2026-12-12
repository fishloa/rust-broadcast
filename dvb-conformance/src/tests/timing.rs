use super::*;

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
#[test]
fn pcr_repetition_is_strict_at_100_ms() {
    assert!(!pcr_repetition_fires(100), "exactly 100 ms is clean");
    assert!(pcr_repetition_fires(101), "101 ms exceeds the limit");
}
#[test]
fn pts_repetition_is_strict_at_its_limit() {
    assert!(!pts_gap_fires(720), "exactly 700 ms is clean");
    assert!(pts_gap_fires(721), "701 ms exceeds the limit");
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
