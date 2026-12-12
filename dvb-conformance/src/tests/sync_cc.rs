use super::*;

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

#[test]
fn pcr_discontinuity_fires_on_a_backward_step_of_50_ms() {
    assert!(
        pcr_discontinuity_fires(27_000_000 - 1_350_000),
        "TR 101 290 2.3b: PCRi+1 - PCRi outside 0..100 ms, so any backward step is an error"
    );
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
