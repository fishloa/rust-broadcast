use super::*;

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
#[test]
fn si_repetition_is_strict_at_ten_seconds() {
    assert!(!si_repetition_fires(10_005), "exactly 10 s is clean");
    assert!(si_repetition_fires(10_006), "10.001 s exceeds the interval");
}
#[test]
fn unreferenced_pid_is_strict_at_its_threshold() {
    assert!(!unreferenced_fires(505), "exactly 500 ms is clean");
    assert!(unreferenced_fires(506), "501 ms exceeds the threshold");
}
#[test]
fn other_repetition_is_strict_at_ten_seconds() {
    assert!(!other_repetition_fires(10_005), "exactly 10 s is clean");
    assert!(
        other_repetition_fires(10_006),
        "10.001 s exceeds the interval"
    );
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
