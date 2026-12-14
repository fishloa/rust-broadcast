use super::*;

#[test]
fn buffer_error_trips_on_tbsys_overflow() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed a PAT section that is large enough to overflow TBsys when
    // packetized at rapid rate (minimal drain time between packets).
    let section = build_large_pat_section();
    let section_len = section.len();
    assert!(
        section_len > 512,
        "test precondition: section {section_len} bytes > TBsys 512 bytes"
    );

    // Packetize with minimal inter-packet timing (1 ms each → TBsys
    // drains only 125 bytes between packets at 125 KB/s).
    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(1), ms(1));
    assert!(
        has_indicator(&events, Indicator::BufferError),
        "TBsys overflow should fire for a >512 byte section with minimal drain"
    );
}
#[test]
fn buffer_error_absent_when_large_section_paced_realistically() {
    // Regression for issue #1035 (C-CONF-1): the section's total length
    // (>512 bytes) exceeds TBsys's capacity as a lump sum, but its bytes
    // arrive one TS packet (~184 bytes) at a time with enough spacing for
    // TBsys to drain between them (H.222.0 §2.4.2.3) — a receiver never
    // holds more than a couple of packets' worth in flight, so Buffer_error
    // must NOT fire. The pre-fix code fed the *whole* reassembled section's
    // length at the single instant it finished reassembling, which
    // overflowed regardless of how realistically the packets were paced.
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_large_pat_section();
    let section_len = section.len();
    assert!(
        section_len > 512,
        "test precondition: section {section_len} bytes > TBsys 512 bytes as a lump sum"
    );

    let packets = packetise_section(PID_PAT, &section);
    // 2 ms/packet: TBsys drains 250 bytes between packets (125 000 bytes/s
    // leak rate), well ahead of each ~184-byte packet payload.
    let events = feed_all(&mut monitor, &packets, ms(1), ms(2));
    assert!(
        !has_indicator(&events, Indicator::BufferError),
        "a >512-byte section paced at realistic TS packet spacing must not overflow TBsys"
    );
}
/// #1035: a DVB SI section (EIT here, PID 0x0012) is not PSI, so its packets
/// never enter TBsys (H.222.0 §2.4.2.1). A real multiplex bursts EIT packets
/// back-to-back; the same >512-byte burst on the PAT PID overflows (the test
/// above), on EIT it must not. Real-capture counterpart:
/// `tests/it/tbsys_real_capture.rs`.
#[test]
fn buffer_error_absent_for_eit_burst_not_psi() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // table_id 0x4E long-form header, section_length 900, zero body; TBsys
    // accounting is per packet and does not depend on the CRC or content.
    let mut section = vec![0u8; 3 + 900];
    section[0] = 0x4E;
    section[1] = 0xB0 | 0x03;
    section[2] = 0x84;
    let packets = packetise_section(0x0012, &section);
    assert!(packets.len() >= 5, "precondition: a multi-packet burst");
    let events = feed_all(&mut monitor, &packets, ms(1), ms(1));
    assert!(
        !has_indicator(&events, Indicator::BufferError),
        "EIT is DVB SI, not PSI: it must not feed TBsys"
    );
}
/// #1035: one overflow episode raises one `Buffer_error`, not one per packet
/// while the buffer stays full (latched like 3.9/3.10).
#[test]
fn buffer_error_is_latched_per_overflow_episode() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let section = build_large_pat_section();
    let packets = packetise_section(PID_PAT, &section);
    assert!(
        packets.len() >= 5,
        "precondition: enough packets to overflow repeatedly"
    );
    let events = feed_all(&mut monitor, &packets, ms(1), ms(1));
    let n = events
        .iter()
        .filter(|e| e.indicator == Indicator::BufferError)
        .count();
    assert_eq!(n, 1, "one episode, one event; got {n}");

    // After TBsys drains empty a second, separate overflow is reported again.
    let events2 = feed_all(&mut monitor, &packets, ms(2000), Duration::from_micros(100));
    let n2 = events2
        .iter()
        .filter(|e| e.indicator == Indicator::BufferError)
        .count();
    assert_eq!(
        n2,
        1,
        "a new episode after a drain is reported once; got {n2}; {:?}",
        events2.iter().map(|e| e.indicator).collect::<Vec<_>>()
    );
}
#[test]
fn buffer_error_absent_on_small_sections() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // A normal PAT section (~16 bytes) should not overflow TBsys
    let section = build_pat_section(&[(0x0001, 0x0100)]);
    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(1), ms(1));
    assert!(
        !has_indicator(&events, Indicator::BufferError),
        "normal PAT section should not overflow TBsys"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.9 Empty_buffer_error ───────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════
#[test]
fn empty_buffer_error_trips_when_tbsys_never_empties_for_1s() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // TBsys drains at 125 000 bytes/s (1 Mbit/s). A single large section
    // (~900 bytes) drains in ~7.2 ms. To keep TBsys non-empty for >1 s
    // across the second empty-interval window (the first window always
    // passes because `empty_since_check` starts true from the initial
    // feed), we flood large PAT sections continuously: each 5 ms section
    // feeds ~900 bytes while only ~625 bytes drain between completions,
    // so occupancy never hits 0.
    //
    // Timeline: first `check_empty_interval` at ~1 s drains the initial
    // `empty_since_check = true` (no error). Second call at ~2 s finds
    // `empty_since_check = false` (buffer never emptied) → error.
    // TR 101 290 v1.4.1 Table 5.0c indicator 3.9.
    let section = build_large_pat_section();
    let section_packets = packetise_section(PID_PAT, &section);

    let section_interval_ms = 5u64;
    let mut events = Vec::new();
    // 450 sections ≈ 2250 ms, enough for two 1 s check windows.
    for section_idx in 0..450u64 {
        for (pkt_idx, pkt) in section_packets.iter().enumerate() {
            let t = Duration::from_millis(section_idx * section_interval_ms + pkt_idx as u64);
            let evts = monitor.feed(pkt, t);
            let evts_slice = evts.to_vec();
            if !evts_slice.is_empty() {
                events.extend(evts_slice);
            }
        }
    }

    assert!(
        has_indicator(&events, Indicator::EmptyBufferError),
        "EmptyBufferError should fire when TBsys never empties for >1 s"
    );
}
#[test]
fn empty_buffer_error_absent_when_buffer_empties_normally() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Feed a small PAT section — TBsys drains at 125 KB/s, so a 20-byte
    // section empties in ~0.16 ms. Any subsequent check within 1 s
    // will find the buffer was empty.
    let section = build_pat_section(&[(0x0001, 0x0100)]);
    let packets = packetise_section(PID_PAT, &section);
    let _events = feed_all(&mut monitor, &packets, ms(5), ms(1));

    // Now advance 500 ms and feed another section — the buffer
    // was emptied well within 1 s.
    let packets2 = packetise_section(PID_PAT, &section);
    let events2 = feed_all(&mut monitor, &packets2, ms(600), ms(1));
    assert!(
        !has_indicator(&events2, Indicator::EmptyBufferError),
        "EmptyBufferError should not fire when buffer empties normally"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// ── 3.10 Data_delay_error ───────────────────────────────────────────────────
// ═══════════════════════════════════════════════════════════════════════════════
#[test]
fn data_delay_error_trips_when_data_lingers_over_1s() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // TBsys drains at 125 000 bytes/s. With continuous large-section
    // feeding at 5 ms per section, the buffer stays non-empty and
    // `first_byte_arrival` stays at the first section's completion
    // time (~5 ms). At t > 1.005 s, delay exceeds 1 s → error.
    // TR 101 290 v1.4.1 Table 5.0c indicator 3.10.
    let section = build_large_pat_section();
    let section_packets = packetise_section(PID_PAT, &section);

    let section_interval_ms = 5u64;
    let mut events = Vec::new();
    for section_idx in 0..250u64 {
        for (pkt_idx, pkt) in section_packets.iter().enumerate() {
            let t = Duration::from_millis(section_idx * section_interval_ms + pkt_idx as u64);
            let evts = monitor.feed(pkt, t);
            let evts_slice = evts.to_vec();
            if !evts_slice.is_empty() {
                events.extend(evts_slice);
            }
        }
    }

    assert!(
        has_indicator(&events, Indicator::DataDelayError),
        "DataDelayError should fire when data stays in TBsys for >1 s"
    );
}
#[test]
fn data_delay_error_absent_with_rapid_drain() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    // Normal PAT section: feeds TBsys, drains at 125 KB/s.
    // For a ~20-byte section, drain time ≈ 0.16 ms, well < 1 s.
    let section = build_pat_section(&[(0x0001, 0x0100)]);
    let packets = packetise_section(PID_PAT, &section);
    let events = feed_all(&mut monitor, &packets, ms(5), ms(1));
    assert!(
        !has_indicator(&events, Indicator::DataDelayError),
        "no delay on normal section"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// New #736 indicators: min-gap, _other repetition, EIT P/F pairing
// ═══════════════════════════════════════════════════════════════════════════════
/// #3483: TBn is created on a PID's first packet, after the model was
/// anchored at the first in-sync packet, so its empty-interval window must be
/// armed where the buffer is created. A low leak estimate (idle warm-up)
/// followed by a flow faster than that estimate leaves TBn occupied across
/// a full one-second window: indicator 3.9 fires exactly once and latches.
#[test]
fn empty_buffer_error_trips_once_for_tbn_that_never_empties() {
    let pid: u16 = 0x0200;
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..10u64 {
        events.extend(monitor.feed(&tbn_packet(pid, cc), ms(10 + i)).to_vec());
        cc = cc.wrapping_add(1);
    }
    for i in 0..2_000u64 {
        let t = ms(2_000) + Duration::from_micros(i * 1_000);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }

    let counted: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::EmptyBufferError && e.pid == Some(Pid::from_wire_masked(pid))
        })
        .collect();
    assert_eq!(
        counted.len(),
        1,
        "TBn 0x{pid:04X} never emptied across a window; expected one 3.9: {counted:#?}"
    );
    assert!(
        counted[0]
            .detail
            .contains("TBn not empty in the last 1 s on PID 0x0200"),
        "detail: {}",
        counted[0].detail
    );
    assert!(
        counted[0].at >= ms(2_000),
        "the first window (0.01 s..1.01 s) was clean; the failure is the second: {}",
        counted[0].at.as_millis()
    );

    let mut later = Vec::new();
    for i in 0..3_000u64 {
        let t = ms(4_000) + Duration::from_micros(i * 1_000);
        later.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }
    assert!(
        !has_indicator(&later, Indicator::EmptyBufferError),
        "3.9 on TBn is latched per PID; later windows must stay quiet: {later:#?}"
    );
}
/// #3483: a clean constant-bitrate flow empties TBn between packets, so no
/// per-PID 3.9 may be raised across three windows.
#[test]
fn empty_buffer_error_absent_for_tbn_cbr_that_empties() {
    let pid: u16 = 0x0201;
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..3_000u64 {
        let t = ms(10) + Duration::from_micros(i * 1_000);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }

    let flagged: Vec<_> = events
        .iter()
        .filter(|e| {
            e.pid == Some(Pid::from_wire_masked(pid))
                && matches!(
                    e.indicator,
                    Indicator::EmptyBufferError | Indicator::DataDelayError
                )
        })
        .collect();
    assert!(
        flagged.is_empty(),
        "a 1.5 Mbit/s CBR flow drains TBn between packets: {flagged:#?}"
    );
}

// ── 3.10 Data_delay_error on per-PID TBn (TR 101 290 Table 5.0c) ───────────
/// TR 101 290 v1.4.1 Table 5.0c indicators 3.9/3.10: a clean constant-bitrate
/// flow must drain TBn between packets, at a modest and at a high rate, so
/// neither the empty-interval nor the data-delay check fires. A broken byte
/// accumulation or bitrate formula collapses the leak estimate to its floor
/// and keeps a 1.5 Mbit/s (188 000 B/s) flow buffered.
#[test]
fn tbn_clean_cbr_flows_raise_no_buffer_errors() {
    for (step_us, label) in [(1_000u64, "1.5 Mbit/s"), (100u64, "15 Mbit/s")] {
        let pid: u16 = 0x0204;
        let events = tbn_cbr_events(pid, step_us, 3_000 * (1_000 / step_us));
        let flagged: Vec<_> = events
            .iter()
            .filter(|e| {
                e.pid == Some(Pid::from_wire_masked(pid))
                    && matches!(
                        e.indicator,
                        Indicator::EmptyBufferError
                            | Indicator::DataDelayError
                            | Indicator::BufferError
                    )
            })
            .collect();
        assert!(
            flagged.is_empty(),
            "{label} CBR over 3 s must keep TBn draining: {flagged:#?}"
        );
    }
}
/// TR 101 290 v1.4.1 Table 5.0c indicator 3.10: a burst that outruns the leak
/// estimate (which sits on the 125 kB/s floor after a slow warm-up) keeps the
/// first byte queued for over one second. The error is latched: exactly one.
#[test]
fn tbn_data_delay_trips_once_for_a_burst_after_a_low_leak_estimate() {
    let pid: u16 = 0x0202;
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..20u64 {
        let t = ms(10 + i * 100);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }
    for i in 0..12_000u64 {
        let t = ms(2_000) + Duration::from_micros(i * 100);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }

    let delay: Vec<_> = events
        .iter()
        .filter(|e| {
            e.indicator == Indicator::DataDelayError && e.pid == Some(Pid::from_wire_masked(pid))
        })
        .collect();
    assert_eq!(delay.len(), 1, "one burst, one latched 3.10: {delay:#?}");
    assert!(
        delay[0]
            .detail
            .contains("TBn data delay exceeds 1 s on PID 0x0202"),
        "detail: {}",
        delay[0].detail
    );
}
/// TR 101 290 v1.4.1 Table 5.0c indicator 3.10 is a strict limit: data still
/// queued exactly 1.000 s after the first byte is clean; at 1.001 s it trips.
#[test]
fn tbn_data_delay_does_not_fire_at_exactly_one_second() {
    let pid: u16 = 0x0203;
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let mut cc = 0u8;
    let mut events = Vec::new();
    for i in 0..10u64 {
        let t = ms(10 + i);
        events.extend(monitor.feed(&tbn_packet(pid, cc), t).to_vec());
        cc = cc.wrapping_add(1);
    }
    let mut at_deadline = Vec::new();
    for i in 0..=1_010u64 {
        let t = ms(2_000) + Duration::from_micros(i * 1_000);
        let raised = monitor.feed(&tbn_packet(pid, cc), t);
        if i == 1_000 {
            at_deadline = raised.to_vec();
        }
        events.extend(raised.to_vec());
        cc = cc.wrapping_add(1);
    }

    assert!(
        !has_indicator(&at_deadline, Indicator::DataDelayError),
        "a delay of exactly 1.000 s is not more than 1 s: {at_deadline:#?}"
    );
    let delay: Vec<_> = events
        .iter()
        .filter(|e| e.indicator == Indicator::DataDelayError)
        .collect();
    assert_eq!(
        delay.len(),
        1,
        "the first packet after the limit (2000 + 1010 ms) raises 3.10 once: {delay:#?}"
    );
    assert_eq!(
        delay[0].at,
        ms(3_001),
        "the first packet after 1.000 s (2000 + 1001 ms) is where the strict limit trips"
    );
}
/// `StdBuffer`'s empty-interval verdict is only raised for a window in which
/// the buffer never emptied, and only once the deadline has passed (equality
/// still belongs to the window).
#[test]
fn std_buffer_empty_interval_needs_a_non_empty_window_past_its_deadline() {
    let mut buf = crate::tstd::StdBuffer::new(512, 125_000, Duration::ZERO);
    buf.arm_empty_interval(Duration::ZERO);
    assert!(
        !buf.feed(100, Duration::ZERO),
        "precondition: 100 bytes fit"
    );

    assert!(
        !buf.check_empty_interval(ms(999)),
        "no window is evaluated before its deadline"
    );
    assert!(
        !buf.check_empty_interval(ms(1_000)),
        "the first window saw the buffer empty after its initial feed"
    );
    assert!(
        buf.check_empty_interval(ms(2_000)),
        "the second window never saw the buffer empty"
    );
    assert!(
        !buf.check_empty_interval(ms(2_999)),
        "the next window is not due before 3.000 s"
    );
}

// ── Overflow-safe drain over an epoch-based or long-idle clock ──────────────
/// A caller clock may jump by years (an epoch-base switch, a capture's
/// timestamps). Draining an occupied buffer across such a gap must clamp to
/// the occupancy instead of multiplying into a `u64` overflow.
#[test]
fn occupied_buffer_drains_across_a_multi_year_gap() {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    acquire_sync(&mut monitor);

    let payload = [0xABu8; 184];
    monitor.feed(
        &make_ts_packet(0x0001, 0, true, false, &[], &payload),
        secs(1),
    );
    monitor.feed(
        &make_ts_packet(0x0001, 1, true, false, &[], &payload),
        secs(1_700_000_000),
    );
    assert_eq!(
        monitor.stats().packets,
        7,
        "five sync packets plus the two CAT packets"
    );
}
/// The clamp must reach zero occupancy even when the buffer was pushed above
/// its capacity (occupancy is tracked, not truncated, so the overflow
/// arithmetic is real).
#[test]
fn std_buffer_clamps_an_oversized_occupancy_across_a_multi_year_gap() {
    let mut buf = crate::tstd::StdBuffer::new(512, 125_000, Duration::ZERO);
    assert!(buf.feed(2_000, Duration::ZERO), "precondition: overflow");
    buf.drain_to(Duration::from_secs(5 * 365 * 24 * 3_600));
    assert_eq!(buf.occupancy(), 0, "a five-year gap drains everything");
}

// ── TBsys capacity and data-delay exact boundaries ─────────────────────────
/// TR 101 290 v1.4.1 Table 5.0c indicator 3.10 on TBsys is strict: data
/// queued exactly 1.000 s after the first byte is clean, 1.001 s trips.
#[test]
fn tbsys_data_delay_trips_only_past_exactly_one_second() {
    let config = Config {
        sync_acquire_packets: 1,
        ..Config::new(core::num::NonZeroUsize::MAX)
    };
    let mut monitor = ConformanceMonitor::with_config(config);

    let payload = [0xABu8; 184];
    let mut at_deadline = Vec::new();
    for ms_offset in 0..=1_001u64 {
        let pkt = make_ts_packet(
            0x0010,
            (ms_offset & 0x0F) as u8,
            false,
            false,
            &[],
            &payload,
        );
        let events = monitor.feed(&pkt, ms(ms_offset));
        if ms_offset == 1_000 {
            at_deadline = events.to_vec();
        }
        if ms_offset == 1_001 {
            assert!(
                has_indicator(events, Indicator::DataDelayError),
                "1.001 s of queued TBsys data is over the strict 1 s limit: {events:#?}"
            );
        }
    }
    assert!(
        !has_indicator(&at_deadline, Indicator::DataDelayError),
        "a delay of exactly 1.000 s is clean: {at_deadline:#?}"
    );
}
/// TBsys capacity is strict: 512 bytes exactly fits; 513 overflows.
#[test]
fn std_buffer_overflow_is_strict_above_capacity() {
    let mut buf = crate::tstd::StdBuffer::new(512, 125_000, Duration::ZERO);
    assert!(!buf.feed(328, Duration::ZERO), "precondition: 328 fits");
    assert!(
        !buf.would_overflow(184, Duration::ZERO),
        "exactly 512 bytes is full, not overflowed"
    );
    assert!(
        buf.would_overflow(185, Duration::ZERO),
        "513 bytes exceeds the 512-byte capacity"
    );
}
fn tstd_monitor_with_pmt(streams: Vec<dvb_si::tables::pmt::PmtStream<'_>>) -> ConformanceMonitor {
    use broadcast_core::Parse;
    use dvb_si::tables::pmt::PmtSection;

    let pmt = PmtSection::new(
        1,
        dvb_si::tables::SectionVersion::new(0, true, 0, 0),
        Pid::from_const(0x0100),
        Default::default(),
        streams,
    );
    let section_bytes = pmt.serialized_bytes();
    let parsed = PmtSection::parse(&section_bytes).expect("PMT round trip");
    let config = Config::for_profile(broadcast_core::Profile::Device)
        .with_tstd_levels(crate::tstd_model::LevelValues::unknown().with_avc(20_000, 25_000))
        .with_tstd_reporting();
    let mut monitor = ConformanceMonitor::with_config(config);
    monitor
        .main_tstd
        .on_pmt(Pid::from_const(0x0020), &parsed, config.tstd_levels);
    monitor.collect_main_tstd_events(Duration::ZERO);
    monitor
}

// H.222.0 §2.14.3.1 with H.264 Table A-1 level 4.0 (MaxBR 20 000, MaxCPB
// 25 000): EBSn = 1200 x 25 000 / 8 = 3 750 000 bytes; MBSn = BSmux + BSoh =
// (0.004 + 1/750) s x 24 000 000 bit/s = 96 000 + 32 000 bits = 16 000 bytes.
// The MultiplexBuffer descriptor (§2.6.52) belongs to ISO/IEC 14496 SL
// streams and must not resize MBn. MPEG-1 audio is "other audio" (3584 bytes,
// §2.4.2.4); DVB AC-3 is 5696 bytes (ETSI TS 101 154 §4.1.6.11). A private
// PES stream with no audio descriptor (subtitles, teletext) is not a T-STD
// audio stream, and ADTS without a channel count is reported unmodelled.
#[test]
fn tstd_pmt_streams_are_sized_from_the_clauses() {
    use crate::tstd_model::{Buffer, Event, Unmodelled};
    use dvb_si::descriptors::any::DescriptorLoop;
    use dvb_si::descriptors::multiplex_buffer::MultiplexBufferDescriptor;
    use dvb_si::tables::pmt::{PmtStream, StreamType};

    let mux_buffer = MultiplexBufferDescriptor {
        mb_buffer_size: 4096,
        tb_leak_rate: 1,
    }
    .serialized_bytes();
    let ac3 = [0x6A_u8, 0x01, 0x00];
    let monitor = tstd_monitor_with_pmt(vec![
        PmtStream::new(
            StreamType::H264,
            Pid::from_const(0x0100),
            DescriptorLoop::new(&mux_buffer),
        ),
        PmtStream::new(
            StreamType::Mpeg1Audio,
            Pid::from_const(0x0101),
            DescriptorLoop::default(),
        ),
        PmtStream::new(
            StreamType::PesPrivateData,
            Pid::from_const(0x0102),
            DescriptorLoop::new(&ac3),
        ),
        PmtStream::new(
            StreamType::PesPrivateData,
            Pid::from_const(0x0103),
            DescriptorLoop::default(),
        ),
        PmtStream::new(
            StreamType::AacAdts,
            Pid::from_const(0x0104),
            DescriptorLoop::default(),
        ),
    ]);
    let model = monitor.main_tstd();
    let capacity = |pid: u16, buffer| model.buffer_capacity(Pid::from_const(pid), buffer);
    assert_eq!(capacity(0x0100, Buffer::Ebn), Some(3_750_000));
    assert_eq!(capacity(0x0100, Buffer::Mbn), Some(16_000));
    assert_eq!(
        model.leak_rate_bps(Pid::from_const(0x0100)),
        Some(24_000_000)
    );
    assert_eq!(capacity(0x0101, Buffer::Bn), Some(3584));
    assert_eq!(capacity(0x0102, Buffer::Bn), Some(5696));
    assert_eq!(model.stream_config(Pid::from_const(0x0103)), None);
    assert_eq!(capacity(0x0104, Buffer::Bn), None);
    assert!(monitor.tstd_findings().iter().any(|finding| matches!(
        finding,
        Event::Unmodelled { pid, reason: Unmodelled::MissingChannelCount, .. }
            if *pid == Pid::from_const(0x0104)
    )));
    assert!(
        monitor.events().is_empty(),
        "an unmodelled stream is not a TR 101 290 indicator: {:?}",
        monitor.events()
    );
}

trait SerializedBytes {
    fn serialized_bytes(&self) -> Vec<u8>;
}

impl<T: Serialize> SerializedBytes for T {
    fn serialized_bytes(&self) -> Vec<u8> {
        let mut bytes = vec![0u8; self.serialized_len()];
        if self.serialize_into(&mut bytes).is_ok() {
            bytes
        } else {
            Vec::new()
        }
    }
}
#[test]
fn tstd_avc_hrd_management_is_reported_unmodelled() {
    use dvb_si::descriptors::any::DescriptorLoop;
    use dvb_si::descriptors::avc_timing_and_hrd::AvcTimingAndHrdDescriptor;
    use dvb_si::tables::pmt::{PmtStream, StreamType};

    let descriptors =
        AvcTimingAndHrdDescriptor::new(true, None, false, false, false).serialized_bytes();
    let monitor = tstd_monitor_with_pmt(vec![PmtStream::new(
        StreamType::H264,
        Pid::from_const(0x0100),
        DescriptorLoop::new(&descriptors),
    )]);
    assert!(monitor.tstd_findings().iter().any(|finding| matches!(
        finding,
        crate::tstd_model::Event::Unmodelled {
            reason: crate::tstd_model::Unmodelled::HrdScheme,
            ..
        }
    )));
    assert!(monitor.events().is_empty());
}
#[test]
fn tstd_tbn_overflows_when_burst_exceeds_rx_by_hand() {
    use crate::tstd::PidStdState;

    // H.222.0 §2.4.2.4: TBSn = 512 bytes; Rxn for other audio =
    // 2 000 000 bit/s = 250 000 byte/s. Over 1 ms exactly 250 bytes drain.
    // 512 - 250 + 300 = 562 bytes, 50 bytes over TBSn.
    let now = Duration::ZERO;
    let mut state = PidStdState::new(250_000, now);
    assert!(!state.tb.feed(512, now));
    let later = now + Duration::from_millis(1);
    assert!(state.tb.feed(300, later));
    assert_eq!(state.tb.occupancy(), 562);
}

// F2: a program whose PCR stops after its first value gives equation 2-5 no
// rate, so its packets cannot be timed. The driver must not hold them
// without bound: with the Device preset at most 4096 packets are held.
// 10 000 video packets follow one PCR, 1 µs of caller time apart (far inside
// the 2.3b limit, so the caller-time fallback never fires).
#[test]
fn tstd_hold_is_bounded_when_pcr_stops() {
    let mut monitor = ConformanceMonitor::with_config(
        Config::for_profile(broadcast_core::Profile::Device).with_tstd_reporting(),
    );
    acquire_sync(&mut monitor);
    let pat = packetise_section(PID_PAT, &build_pat_section(&[(1, 0x0100)]));
    feed_all(&mut monitor, &pat, ms(5), ms(1));
    let pmt = packetise_section(0x0100, &build_pmt_section(1, 0x0200, &[0x0200]));
    feed_all(&mut monitor, &pmt, ms(10), ms(1));
    let af = make_pcr_adaptation(0, 0, false, false);
    let start = ms(20);
    monitor.feed(
        &make_ts_packet(0x0200, 0, true, true, &af, &[0xA5; 176]),
        start,
    );
    for i in 1..10_000_u64 {
        let packet = make_ts_packet(0x0200, (i & 0x0F) as u8, false, false, &[], &[0xA5; 184]);
        monitor.feed(&packet, start + Duration::from_micros(i));
    }
    assert!(
        monitor.main_tstd.held_len() <= 4096,
        "held {} packets after one PCR",
        monitor.main_tstd.held_len()
    );
    assert_eq!(
        monitor.config.tstd_max_held_packets.get(),
        4096,
        "Device preset"
    );
}

// F2: the bound is the caller's, and reaching it is reported once, with the
// packets dropped (no rate yet) rather than timed.
#[test]
fn tstd_hold_limit_is_reported() {
    let mut monitor = ConformanceMonitor::with_config(
        Config::for_profile(broadcast_core::Profile::Device)
            .with_tstd_reporting()
            .with_tstd_max_held_packets(crate::preset_units::non_zero(100)),
    );
    acquire_sync(&mut monitor);
    let pat = packetise_section(PID_PAT, &build_pat_section(&[(1, 0x0100)]));
    feed_all(&mut monitor, &pat, ms(5), ms(1));
    let pmt = packetise_section(0x0100, &build_pmt_section(1, 0x0200, &[0x0200]));
    feed_all(&mut monitor, &pmt, ms(10), ms(1));
    let af = make_pcr_adaptation(0, 0, false, false);
    let start = ms(20);
    monitor.feed(
        &make_ts_packet(0x0200, 0, true, true, &af, &[0xA5; 176]),
        start,
    );
    let mut findings = Vec::new();
    for i in 1..1_000_u64 {
        let packet = make_ts_packet(0x0200, (i & 0x0F) as u8, false, false, &[], &[0xA5; 184]);
        monitor.feed(&packet, start + Duration::from_micros(i));
        findings.extend_from_slice(monitor.tstd_findings());
        assert!(monitor.main_tstd.held_len() <= 100);
    }
    let limits: Vec<_> = findings
        .iter()
        .filter(|f| matches!(f, crate::tstd_model::Event::HoldLimit { .. }))
        .collect();
    assert_eq!(limits.len(), 1, "{findings:?}");
    assert!(matches!(
        limits[0],
        crate::tstd_model::Event::HoldLimit { pid, packets: 101, timed: false }
            if *pid == Pid::from_const(0x0200)
    ));
    assert!(monitor.events().is_empty(), "{:?}", monitor.events());
}
