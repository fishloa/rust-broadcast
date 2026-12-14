use super::*;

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
#[test]
fn pat_presence_is_strict_at_its_limit() {
    assert!(!pat_presence_fires(505), "exactly 500 ms is clean");
    assert!(pat_presence_fires(506), "501 ms exceeds the limit");
}
#[test]
fn pmt_presence_is_strict_at_its_limit() {
    assert!(!pmt_presence_fires(510), "exactly 500 ms is clean");
    assert!(pmt_presence_fires(511), "501 ms exceeds the limit");
}
#[test]
fn pid_absence_is_strict_at_five_seconds() {
    assert!(!pid_absence_fires(5_010), "exactly 5 s is clean");
    assert!(pid_absence_fires(5_011), "5.001 s exceeds the period");
}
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
