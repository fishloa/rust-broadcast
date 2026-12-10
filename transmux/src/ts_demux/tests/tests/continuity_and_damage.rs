/// A valid TS null packet (PID 0x1FFF, AFC=01, CC=0).
pub(crate) fn null_packet() -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = 0x1F;
    p[2] = 0xFF;
    p[3] = 0x10;
    p
}

/// Helper: build a TS packet with explicit tei, pusi, pid, cc, adaptation
/// field, and payload.
fn ts_packet_degradation(
    tei: bool,
    pid: Pid,
    cc: u8,
    afc: u8,
    adaptation: Option<&[u8]>,
    payload: &[u8],
) -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFFu8; TS_PACKET_SIZE];
    p[0] = 0x47;
    p[1] = (if tei { 0x80 } else { 0x00 }) | ((pid.value() >> 8) as u8 & PID_HI_MASK);
    p[2] = (pid.value() & 0xFF) as u8;
    p[3] = afc | (cc & 0x0F);

    let mut off = 4usize;
    if let Some(af) = adaptation {
        let af_len = af.len() as u8;
        p[off] = af_len;
        off += 1;
        p[off..off + af.len()].copy_from_slice(af);
        off += af.len();
    }
    // Copy payload into remaining space.
    let payload_end = off + payload.len().min(TS_PACKET_SIZE - off);
    p[off..payload_end].copy_from_slice(&payload[..payload_end - off]);
    p
}

// ── TEI test ────────────────────────────────────────────────────────────

#[test]
fn tei_set_packet_emits_transport_error() {
    let mut demux = StreamingTsDemux::new(test_limits());
    // Bootstrap TsResync lock with enough null packets.
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }
    let pkt = ts_packet_degradation(
        true, // tei
        Pid::from_const(0x0100),
        0,
        0x10, // AFC=01 (payload only)
        None,
        b"some payload",
    );
    demux.feed(&pkt).expect("valid timing");
    let events: Vec<_> = std::iter::from_fn(|| demux.poll_event()).collect();
    let degraded: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            DemuxEvent::InputDegraded {
                kind, provenance, ..
            } => Some((*kind, *provenance)),
            _ => None,
        })
        .collect();
    assert_eq!(degraded.len(), 1, "expected exactly one InputDegraded");
    assert_eq!(degraded[0].0, InputDegradation::TransportError);
    assert_eq!(degraded[0].1.pid, Some(Pid::from_const(0x0100)));
    // packet_index includes the bootstrap null packets.
    assert_eq!(
        degraded[0].1.packet_index,
        Some(mpeg_ts::resync::LOCK_CONFIRMATIONS as u64 + 1)
    );
}

// ── Clean fixture: h264-aac.ts produces zero InputDegraded ───────────────

#[test]
fn h264_aac_clean_fixture_produces_zero_input_degraded() {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("h264-aac.ts");
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&data).expect("valid timing");
    demux.finish().expect("valid timing");
    let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
        .collect();
    assert!(
        degraded.is_empty(),
        "h264-aac.ts must produce zero InputDegraded events, got {degraded:?}"
    );
}

// ── m6-discontinuity.ts smoke ───────────────────────────────────────────

/// The m6-discontinuity fixture is a real, lossy capture — it has genuine
/// CC gaps AND signalled discontinuities. This test asserts the gap count
/// matches media-doctor's CcAnomalyCheck (877) — the two must agree.
#[test]
fn m6_discontinuity_fixture_gap_count_matches_media_doctor() {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("m6-discontinuity.ts");
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&data).expect("valid timing");
    demux.finish().expect("valid timing");

    let gap_count = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| {
            matches!(
                e,
                DemuxEvent::InputDegraded {
                    kind: InputDegradation::ContinuityGap { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        gap_count, 877,
        "m6-discontinuity.ts must produce exactly 877 ContinuityGap events \
         (matching media-doctor CcAnomalyCheck); any divergence means the \
         exclusion rules disagree with the two in-repo reference \
         implementations"
    );
}

/// The same fixture — CC gaps AND signalled discontinuities. This test
/// just confirms the fixture plays through without panicking and that
/// signalled discontinuities are still observed as `Discontinuity` events.
#[test]
fn m6_discontinuity_fixture_plays_through() {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("..");
    path.push("fixtures");
    path.push("ts");
    path.push("m6-discontinuity.ts");
    let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&data).expect("valid timing");
    demux.finish().expect("valid timing");

    let mut saw_discontinuity = false;
    while let Some(event) = demux.poll_event() {
        if matches!(event, DemuxEvent::Discontinuity { .. }) {
            saw_discontinuity = true;
        }
    }
    assert!(
        saw_discontinuity,
        "m6-discontinuity.ts must produce at least one Discontinuity event"
    );
}

// ── Legal duplicate: same CC + identical payload emits nothing ──────────

#[test]
fn legal_duplicate_same_cc_and_identical_payload_emits_nothing() {
    let mut demux = StreamingTsDemux::new(test_limits());
    // Bootstrap TsResync lock.
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }
    let payload = b"duplicate payload bytes";
    let pkt = |cc: u8| -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = 0x00; // PID=0
        p[2] = 0x31; // PID=0x0031
        p[3] = 0x10 | (cc & 0x0F); // AFC=01
        let end = 4 + payload.len().min(TS_PACKET_SIZE - 4);
        p[4..end].copy_from_slice(&payload[..end - 4]);
        p
    };

    // First packet: CC=0.
    demux.feed(&pkt(0)).expect("valid timing");
    // Second packet: legal duplicate — same CC=0, identical payload.
    demux.feed(&pkt(0)).expect("valid timing");

    let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
        .collect();
    assert!(
        degraded.is_empty(),
        "legal duplicate must not emit InputDegraded, got {degraded:?}"
    );
}

// ── r04-W49: duplicates are not reassembled; gap AUs are dropped ────────

/// ITU-T H.222.0 §2.4.3.3: "In transport streams, duplicate packets may be
/// sent as two, and only two, consecutive transport stream packets of the
/// same PID… In duplicate packets each byte of the original packet shall be
/// duplicated, with the exception that in the program clock reference
/// fields, if present, a valid value shall be encoded." The decoder shall
/// discard the duplicate — the demux used to detect it for the CC check and
/// then feed it to the reassembler anyway, so the PES contained those 184
/// bytes twice and every access unit was corrupt.
///
/// Real packet layout: a PES header + `PES_packet_length` spanning two TS
/// packets on one PID, each sent twice (the second copy re-encoding its PCR
/// so the pair is a legal duplicate only under the byte-compare-except-PCR
/// rule the shared `ts_dup` helper implements). The delivered sample must be
/// one whole PES payload, with no byte repeated.
#[test]
fn legal_duplicate_packets_are_not_reassembled_twice() {
    /// A private-PES data stream (`stream_type` 0x06) carried as one
    /// `Sample` per PES — the simplest carrier for a byte-exact check.
    const DATA_BYTES: usize = 1000;

    // Two TS payloads' worth of PES: 4-byte start code + length + flags +
    // `PES_header_data_length` 0, then the payload — long enough to span
    // two packets so a duplicated continuation really would append twice.
    let body: Vec<u8> = (0..DATA_BYTES).map(|i| (i & 0xFF) as u8).collect();
    let pes_len = (3 + body.len()) as u16;
    let mut pes = Vec::new();
    pes.extend_from_slice(&[0x00, 0x00, 0x01, 0xBD]);
    pes.extend_from_slice(&pes_len.to_be_bytes());
    pes.push(0x80); // '10' marker, not scrambled
    pes.push(0x00); // PTS_DTS_flags = '00'
    pes.push(0x00); // PES_header_data_length = 0
    pes.extend_from_slice(&body);
    assert!(
        pes.len() > TS_MAX_PAYLOAD_BYTES,
        "the PES must span more than one TS packet for this test to mean anything"
    );

    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
    ));

    // Every packet of the PES is followed by its legal §2.4.3.3 duplicate
    // (same CC, same bytes). The duplicate of the *first* packet is the
    // decisive one: it must not be appended to the access unit in
    // progress, or the payload gains 184 spurious bytes in the middle.
    let mut cc = 0u8;
    let mut sent = 0usize;
    let mut dups = 0usize;
    while sent < pes.len() {
        let take = (pes.len() - sent).min(TS_MAX_PAYLOAD_BYTES);
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = ((ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK)
            | if sent == 0 { 0x40 } else { 0x00 };
        pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
        pkt[3] = 0x10 | (cc & 0x0F);
        pkt[4..4 + take].copy_from_slice(&pes[sent..sent + take]);
        input.extend_from_slice(&pkt);
        // The legal duplicate: same CC, byte-identical (a re-encoded PCR
        // would also be legal, but this PES carries no PCR).
        input.extend_from_slice(&pkt);
        dups += 1;
        sent += take;
        cc = cc.wrapping_add(1);
    }
    assert!(
        dups >= 3,
        "the PES must span several packets for a duplicate append to be observable ({dups} packets)"
    );

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.finish().expect("valid timing");
    let samples: Vec<Sample> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample),
            _ => None,
        })
        .collect();
    assert!(
        dups >= 2,
        "the fixture must really contain duplicates ({dups} emitted)"
    );
    assert_eq!(samples.len(), 1, "one PES => one Data sample");
    assert_eq!(
        samples[0].data.as_ref(),
        body.as_slice(),
        "the delivered sample must be the PES *payload* exactly once — a reassembled duplicate appends its 184 bytes a second time"
    );
}

/// A continuity-counter gap loses at least one 184-byte payload, so the
/// access unit being reassembled is missing bytes. The demux must drop it,
/// not deliver it truncated — the IR cannot tell a complete PES from a
/// truncated one, so every downstream muxer would write the corruption out.
///
/// The *next* access unit, which begins with its own `payload_unit_start`,
/// is intact from its first byte and must still be delivered.
#[test]
fn cc_gap_drops_the_access_unit_it_truncated_but_not_the_next_one() {
    let au1 = long_data_au();
    let au2 = long_data_au_alt();
    let pes1 = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
    let pes2 = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
    assert!(
        pes1.len() > TS_MAX_PAYLOAD_BYTES && pes2.len() > TS_MAX_PAYLOAD_BYTES,
        "both access units must span more than one TS packet"
    );

    let mut input = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        input.extend_from_slice(&null_packet());
    }
    input.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    input.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
    ));

    // AU 1: only its first packet survives; the continuation is lost, so
    // the next packet on the PID jumps the CC by two. AU 2 follows with
    // its own `payload_unit_start`, whole.
    let pkt1 = pes_packets(ES_PID_UNDER_TEST, 0, &pes1);
    assert_eq!(pkt1.len(), 2 * TS_PACKET_SIZE, "AU 1 must span two packets");
    input.extend_from_slice(&pkt1[..TS_PACKET_SIZE]);
    let pkt2 = pes_packets(ES_PID_UNDER_TEST, 2, &pes2);

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.feed(&pkt2).expect("valid timing");
    demux.finish().expect("valid timing");

    let degraded = std::iter::from_fn(|| demux.poll_event()).any(|e| {
        matches!(
            e,
            DemuxEvent::InputDegraded {
                kind: InputDegradation::ContinuityGap { .. },
                ..
            }
        )
    });
    assert!(
        degraded,
        "the lost continuation must be reported as a CC gap"
    );

    let mut demux = StreamingTsDemux::new(test_limits());
    demux.feed(&input).expect("valid timing");
    demux.feed(&pkt2).expect("valid timing");
    demux.finish().expect("valid timing");
    let samples: Vec<Sample> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::Sample { sample, .. } => Some(sample),
            _ => None,
        })
        .collect();
    assert_eq!(
        samples.len(),
        1,
        "only the intact access unit may be delivered, got {} samples",
        samples.len()
    );
    assert_eq!(
        samples[0].data.as_ref(),
        au2.as_slice(),
        "the delivered sample must be the second, whole access unit"
    );
}

// ── CC gap (synthetic) ──────────────────────────────────────────────────

#[test]
fn cc_gap_emits_continuity_gap() {
    let mut demux = StreamingTsDemux::new(test_limits());
    // Bootstrap TsResync lock.
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }
    let payload_a = b"first packet";
    let payload_b = b"second different";
    let pkt = |cc: u8, payload: &[u8]| -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = 0x00;
        p[2] = 0x42; // PID=0x0042
        p[3] = 0x10 | (cc & 0x0F); // AFC=01
        let end = 4 + payload.len().min(TS_PACKET_SIZE - 4);
        p[4..end].copy_from_slice(&payload[..end - 4]);
        p
    };

    // First packet: CC=0.
    demux.feed(&pkt(0, payload_a)).expect("valid timing");
    // Second packet: CC=5 (gap: expected=1, got=5), different payload.
    demux.feed(&pkt(5, payload_b)).expect("valid timing");

    let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::InputDegraded {
                kind, provenance, ..
            } => Some((kind, provenance)),
            _ => None,
        })
        .collect();
    assert_eq!(
        degraded.len(),
        1,
        "expected exactly one InputDegraded on CC gap"
    );
    assert_eq!(
        degraded[0].0,
        InputDegradation::ContinuityGap {
            expected: 1,
            got: 5
        }
    );
    assert_eq!(degraded[0].1.pid, Some(Pid::from_const(0x0042)));
    // packet_index of the second packet (the gap), offset by bootstrap nulls.
    assert_eq!(
        degraded[0].1.packet_index,
        Some(mpeg_ts::resync::LOCK_CONFIRMATIONS as u64 + 2)
    );
}

// ── Mutation proof: disabling duplicate check produces false positives ──

/// Confirms that the duplicate-detection exclusion is load-bearing: if we
/// craft a synthetic scenario where a legal duplicate would appear and
/// assert that the *undecorated* CC gap fires, the test must PASS (the
/// real implementation skips duplicates correctly, so this test documents
/// that duplicates are NOT reported). The mutation proof is the inverse:
/// if an engineer removes the duplicate check, the CC=0 duplicate packet
/// WOULD fire a ContinuityGap — but since we're testing the actual code
/// (not a mutated copy), we assert the gap is absent.
#[test]
fn mutation_proof_duplicate_exclusion_is_load_bearing() {
    // This test exercises the duplicate path: two packets on same PID,
    // same CC, identical payload. If duplicate detection were removed,
    // the second packet would trigger a ContinuityGap { expected: 1, got: 0 }.
    // Since the real code skips it, we expect zero InputDegraded.
    let mut demux = StreamingTsDemux::new(test_limits());
    // Bootstrap TsResync lock.
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }
    let payload = b"identical";
    let pkt = |cc: u8| -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = 0x00;
        p[2] = 0x55;
        p[3] = 0x10 | (cc & 0x0F);
        let end = 4 + payload.len().min(TS_PACKET_SIZE - 4);
        p[4..end].copy_from_slice(&payload[..end - 4]);
        p
    };
    demux.feed(&pkt(0)).expect("valid timing");
    demux.feed(&pkt(0)).expect("valid timing"); // legal duplicate — same CC, same payload

    let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
        .collect();
    assert!(
        degraded.is_empty(),
        "legal duplicate must not fire InputDegraded; \
         would produce ContinuityGap {{ expected: 1, got: 0 }} if exclusion were removed"
    );
}

// ── Mutation proof: change duplicate payload, confirm gap fires ─────────

/// If the payload changes but CC is the same, it is NOT a legal duplicate
/// — it's a genuine gap (or at minimum, it's not the spec-blessed
/// duplicate case). This test confirms the code does NOT treat it as a
/// duplicate.
#[test]
fn mutation_proof_changed_payload_same_cc_is_not_a_duplicate() {
    let mut demux = StreamingTsDemux::new(test_limits());
    // Bootstrap TsResync lock.
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }
    let pkt = |cc: u8, payload: &[u8]| -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = 0x00;
        p[2] = 0x66;
        p[3] = 0x10 | (cc & 0x0F);
        let end = 4 + payload.len().min(TS_PACKET_SIZE - 4);
        p[4..end].copy_from_slice(&payload[..end - 4]);
        p
    };
    demux.feed(&pkt(0, b"first")).expect("valid timing");
    demux.feed(&pkt(0, b"second")).expect("valid timing"); // same CC, DIFFERENT payload — NOT a duplicate

    let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
        .filter_map(|e| match e {
            DemuxEvent::InputDegraded { kind, .. } => Some(kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        degraded.len(),
        1,
        "same CC + different payload must fire InputDegraded"
    );
    assert!(matches!(
        degraded[0],
        InputDegradation::ContinuityGap { .. }
    ));
}

// ── Mutation proof: signalled discontinuity skips CC gap ────────────────

/// A packet whose adaptation field sets `discontinuity_indicator` must
/// emit `Discontinuity`, not `InputDegraded::ContinuityGap`, even if its
/// CC is a gap. This confirms the exclusion rule: if an engineer removes
/// the `discontinuity_signalled` check, this test's assertion that no
/// ContinuityGap appeared would fail.
#[test]
fn mutation_proof_signalled_discontinuity_suppresses_cc_gap() {
    let mut demux = StreamingTsDemux::new(test_limits());
    // Bootstrap TsResync lock.
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }
    let payload = b"payload";

    // First packet: CC=0, no adaptation, PID=0x0077.
    demux
        .feed(&ts_packet_degradation(
            false,
            Pid::from_const(0x0077),
            0,
            0x10,
            None,
            payload,
        ))
        .expect("valid timing");
    // Second packet: CC=5 (gap), BUT adaptation field with
    // discontinuity_indicator=1. Should emit Discontinuity, NOT
    // InputDegraded::ContinuityGap.
    let af = [
        0x80u8, // discontinuity_indicator=1, no other flags
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // stuffing
    ];
    demux
        .feed(&ts_packet_degradation(
            false,
            Pid::from_const(0x0077),
            5,
            0x30,
            Some(&af),
            payload, // AFC=11
        ))
        .expect("valid timing");

    let mut saw_discontinuity = false;
    let mut saw_cc_gap = false;
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::Discontinuity { .. } => saw_discontinuity = true,
            DemuxEvent::InputDegraded {
                kind: InputDegradation::ContinuityGap { .. },
                ..
            } => saw_cc_gap = true,
            _ => {}
        }
    }
    assert!(
        saw_discontinuity,
        "packet with discontinuity_indicator must emit Discontinuity"
    );
    assert!(
        !saw_cc_gap,
        "packet with discontinuity_indicator must NOT emit ContinuityGap — \
         the exclusion rule was removed or broken"
    );
}

// ── Mutation proof: CC wraps correctly ──────────────────────────────────

#[test]
fn cc_wraps_at_15_to_0_without_false_gap() {
    let mut demux = StreamingTsDemux::new(test_limits());
    // Bootstrap TsResync lock.
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }
    let pkt = |cc: u8| -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = 0x00;
        p[2] = 0x88;
        p[3] = 0x10 | (cc & 0x0F);
        p[4..11].copy_from_slice(b"payload");
        p
    };

    // CC 14, 15, 0 — no gap, normal wrap.
    demux.feed(&pkt(14)).expect("valid timing");
    demux.feed(&pkt(15)).expect("valid timing");
    demux.feed(&pkt(0)).expect("valid timing");

    let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
        .collect();
    assert!(
        degraded.is_empty(),
        "normal CC wrap 15→0 must not emit InputDegraded, got {degraded:?}"
    );
}

// ── Regression: post-discontinuity legal CC is not a false gap (defect 1) ─

/// Regression test for the review-found false positive: a payload-bearing
/// signalled discontinuity must NOT prevent `last_cc` from being updated.
/// The next legal CC (discontinuity's CC + 1) must emit nothing.
///
/// Derived from the real pid 0x0083 sequence in m6-discontinuity.ts:
/// packet N carries discontinuity_indicator + CC=X; packet N+1 is the
/// next legal payload-bearing packet with CC=(X+1) & 0x0F.
#[test]
fn post_discontinuity_legal_cc_emits_nothing() {
    let mut demux = StreamingTsDemux::new(test_limits());
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }

    let payload = b"payload";
    // First: normal packet, CC=0, PID=0x0083.
    demux
        .feed(&ts_packet_degradation(
            false,
            Pid::from_const(0x0083),
            0,
            0x10,
            None,
            payload,
        ))
        .expect("valid timing");
    // Second: discontinuity_indicator=1, CC=5 (gap — suppressed event, but state updated).
    let af = [0x80u8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    demux
        .feed(&ts_packet_degradation(
            false,
            Pid::from_const(0x0083),
            5,
            0x30,
            Some(&af),
            payload,
        ))
        .expect("valid timing");
    // Third: legal follow-up, CC=6 ((5+1) & 0x0F). Must NOT fire ContinuityGap.
    demux
        .feed(&ts_packet_degradation(
            false,
            Pid::from_const(0x0083),
            6,
            0x10,
            None,
            payload,
        ))
        .expect("valid timing");

    let gaps: Vec<_> = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| {
            matches!(
                e,
                DemuxEvent::InputDegraded {
                    kind: InputDegradation::ContinuityGap { .. },
                    ..
                }
            )
        })
        .collect();
    assert!(
        gaps.is_empty(),
        "post-discontinuity legal CC must not fire ContinuityGap; \
         discontinuity_indicator suppresses the event but updates last_cc. \
         Got {gaps:?}"
    );
}

// ── Regression: PCR-only adaptation-field change is NOT a false duplicate mismatch (defect 2) ─

/// Regression test for the review-found false positive: a legal duplicate
/// whose only difference is a re-encoded PCR in the adaptation field must
/// still be recognised as a duplicate. The duplicate check compares
/// `pkt.payload`, not `raw[4..]` (which includes the adaptation field).
///
/// Derived from the real PCR-bearing PID behaviour in broadcast streams.
#[test]
fn pcr_variation_in_adaptation_field_is_still_a_legal_duplicate() {
    let mut demux = StreamingTsDemux::new(test_limits());
    let null = null_packet();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        demux.feed(&null).expect("valid timing");
    }

    let payload = b"identical payload for duplicate test";

    // First: CC=0, PID=0x0100, adaptation field with PCR=100.
    let af_pcr_100 = [
        0x10u8, // PCR flag only
        0x00, 0x00, 0x00, 0x00, 0x7E, 0x64, // PCR = 100 (encoded as 6-byte PCR field)
    ];
    demux
        .feed(&ts_packet_degradation(
            false,
            Pid::from_const(0x0100),
            0,
            0x30, // AFC=11: adaptation + payload
            Some(&af_pcr_100),
            payload,
        ))
        .expect("valid timing");

    // Second: CC=0 (legal duplicate), same payload, adaptation field with
    // PCR=200 (different PCR encoding — NOT a different payload).
    let af_pcr_200 = [
        0x10u8, // PCR flag only
        0x00, 0x00, 0x00, 0x00, 0x7E, 0xC8, // PCR = 200
    ];
    demux
        .feed(&ts_packet_degradation(
            false,
            Pid::from_const(0x0100),
            0, // same CC
            0x30,
            Some(&af_pcr_200),
            payload, // same payload
        ))
        .expect("valid timing");

    let gaps: Vec<_> = std::iter::from_fn(|| demux.poll_event())
        .filter(|e| {
            matches!(
                e,
                DemuxEvent::InputDegraded {
                    kind: InputDegradation::ContinuityGap { .. },
                    ..
                }
            )
        })
        .collect();
    assert!(
        gaps.is_empty(),
        "PCR-only adaptation-field change must not break duplicate detection; \
         duplicate check uses pkt.payload, not raw[4..]. Got {gaps:?}"
    );
}

// ── Cross-PES audio frame carry (issue #1160) ──────────────────────────
//
// PROVENANCE: synthetic, deliberately and necessarily. The defect needs a
// muxer that does not align PES to audio frames at *known* offsets
// (including a split inside the 4-byte header), so the byte positions are
// the test input; no broadcast capture may be committed (licence rule).
// Frames are spec-valid: MPEG-1 Layer II headers per ISO/IEC 11172-3
// §2.4.1.3 (48 kHz, 192 kbit/s, with a padding bit on every third frame so
// frame lengths vary 576/577), ADTS headers per ISO/IEC 13818-7 §6.2 built
// by the crate's own `build_adts_header` (48 kHz AAC-LC stereo, variable
// length). Bodies never contain `0xFF`, so there is no false syncword to
// confuse the *test oracle* (the false-sync behaviour has its own tests).
// The one real-capture run is `tests/it/mpeg_legacy.rs`'s
// `mpeg_audio_resyncs_across_pes_boundaries` over the committed
// `mpeg2-mp2-pes-misaligned.ts`.

/// PES `stream_id` of the first MPEG audio stream (ISO/IEC 13818-1
/// Table 2-22, `110x xxxx`).
const ES_STREAM_ID_MPEG_AUDIO: u8 = 0xC0;
/// Track timescale of the 48 kHz test streams.
const CARRY_SAMPLE_RATE: i64 = 48_000;
/// PTS (90 kHz) of the first frame.
const CARRY_BASE_PTS_90K: i64 = 90_000;
/// The same instant in 48 kHz track ticks.
const CARRY_BASE_TRACK: i64 = CARRY_BASE_PTS_90K * CARRY_SAMPLE_RATE / 90_000;
/// MP2 Layer II frame: 1152 samples (ISO/IEC 11172-3 §2.4.1.3) = 2160 ticks
/// of 90 kHz at 48 kHz.
const MP2_SAMPLES: i64 = 1152;
/// AAC frame: 1024 samples = 1920 ticks of 90 kHz at 48 kHz.
const AAC_SAMPLES: i64 = 1024;
/// Frames per synthetic elementary stream.
const CARRY_FRAMES: usize = 16;

/// Deterministic filler, never `0xFF`.
fn body_bytes(seed: usize, len: usize) -> Vec<u8> {
    let mut x = (seed as u32)
        .wrapping_mul(2_654_435_761)
        .wrapping_add(12_345);
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((x >> 24) as u8) % 0xFE
        })
        .collect()
}

/// MPEG-1 Layer II, 192 kbit/s, 48 kHz, stereo, no CRC; padded when
/// `n % 3 == 0` (ISO/IEC 11172-3 §2.4.1.3: `144 * 192000 / 48000 + pad`).
fn mp2_frame(n: usize) -> Vec<u8> {
    let pad = n.is_multiple_of(3);
    let len = 576 + usize::from(pad);
    // sync(8) | sync(3) id=1 layer=II protection_bit=1 | bitrate_idx 10,
    // sampling_frequency 48k, padding | mode=stereo.
    let mut f = alloc::vec![0xFF, 0xFD, 0xA4 | (u8::from(pad) << 1), 0x00];
    f.extend_from_slice(&body_bytes(n, len - 4));
    let hdr = MpegAudioFrameHeader::parse(&f).expect("valid MP2 header");
    assert_eq!(hdr.frame_length(), len);
    assert_eq!(hdr.samples_per_frame() as i64, MP2_SAMPLES);
    assert_eq!(hdr.sample_rate(), 48_000);
    f
}

/// 48 kHz AAC-LC stereo ADTS frame, 100..300 body bytes.
fn adts_frame(n: usize) -> Vec<u8> {
    /// AAC-LC `profile` = audio_object_type - 1.
    const PROFILE_AAC_LC: u8 = 1;
    /// `sampling_frequency_index` of 48 kHz (ISO/IEC 14496-3 Table 1.16).
    const SFI_48000: u8 = 3;
    const CHANNELS_STEREO: u8 = 2;
    let body = 100 + (n * 37) % 200;
    let len = ADTS_HEADER_SIZE + body;
    let mut f = broadcast_bitstream::aac_asc::build_adts_header(
        PROFILE_AAC_LC,
        SFI_48000,
        CHANNELS_STEREO,
        len as u16,
    )
    .to_vec();
    f.extend_from_slice(&body_bytes(n, body));
    assert_eq!(
        parse_adts_header(&f).expect("ADTS").frame_length() as usize,
        len
    );
    f
}

/// A synthetic elementary stream: the frames, their concatenation and each
/// frame's start offset in it.
struct AudioEs {
    frames: Vec<Vec<u8>>,
    es: Vec<u8>,
    starts: Vec<usize>,
}

fn audio_es(frames: Vec<Vec<u8>>) -> AudioEs {
    let mut es = Vec::new();
    let mut starts = Vec::new();
    for f in &frames {
        starts.push(es.len());
        es.extend_from_slice(f);
    }
    AudioEs { frames, es, starts }
}

/// Packetise `es` into PES packets of the repeating `chunk_sizes` — cut
/// wherever those land, ignoring frame boundaries — each PES stamped, per
/// ISO/IEC 13818-1 §2.4.3.7, with the PTS of the first frame that
/// *commences* in it (and unstamped when none does).
fn audio_ts(
    stream_type: u8,
    es: &AudioEs,
    chunk_sizes: &[usize],
    frame_ticks_90k: i64,
) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        out.extend_from_slice(&null_packet());
    }
    out.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    out.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, stream_type),
    ));
    let (mut off, mut i, mut cc) = (0usize, 0usize, 0u8);
    while off < es.es.len() {
        let end = (off + chunk_sizes[i % chunk_sizes.len()]).min(es.es.len());
        i += 1;
        let first = es.starts.iter().position(|&s| s >= off && s < end);
        let pes = match first {
            Some(k) => pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + k as i64 * frame_ticks_90k,
                None,
                &es.es[off..end],
            ),
            None => pes_packet_untimed(ES_STREAM_ID_MPEG_AUDIO, &es.es[off..end]),
        };
        let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        out.extend_from_slice(&packets);
        off = end;
    }
    out
}

/// Does some PES boundary of `chunk_sizes` fall 1..`hdr_len` bytes after a
/// frame start, i.e. inside a frame header?
fn splits_inside_a_header(es: &AudioEs, chunk_sizes: &[usize], hdr_len: usize) -> bool {
    let (mut off, mut i) = (0usize, 0usize);
    while off < es.es.len() {
        off += chunk_sizes[i % chunk_sizes.len()];
        i += 1;
        if es.starts.iter().any(|&s| off > s && off < s + hdr_len) {
            return true;
        }
    }
    false
}

/// `(data, dts, pts, duration)` of every emitted sample plus the number of
/// `Discontinuity` events, driving [`StreamingTsDemux`] in `chunk`-byte feeds.
type Observed = (Vec<(Vec<u8>, Option<i64>, Option<i64>, Option<u32>)>, usize);

fn observe(ts: &[u8], chunk: usize) -> Observed {
    let mut d = StreamingTsDemux::new(test_limits());
    let mut samples = Vec::new();
    let mut disc = 0usize;
    let mut drain = |d: &mut StreamingTsDemux| {
        while let Some(e) = d.poll_event() {
            match e {
                DemuxEvent::Sample { sample, .. } => samples.push((
                    sample.data.to_vec(),
                    sample.timing.and_then(|t| t.dts()),
                    sample.timing.and_then(|t| t.pts()),
                    sample.timing.and_then(|t| t.duration()),
                )),
                DemuxEvent::Discontinuity { .. } => disc += 1,
                _ => {}
            }
        }
    };
    for c in ts.chunks(chunk) {
        d.feed(c).expect("valid timing");
        drain(&mut d);
    }
    d.finish().expect("valid timing");
    drain(&mut d);
    (samples, disc)
}

/// The whole contract for one stream: every frame byte-exact, count equal,
/// PTS == the frame-exact rule, no `Discontinuity`, identical through the
/// batch demuxer and the streaming one fed in arbitrary chunk splits, and
/// zero gaps after a `TsMuxStage` round trip.
fn assert_carry_contract(
    label: &str,
    stream_type: u8,
    es: &AudioEs,
    strip: usize,
    samples_per_frame: i64,
    chunk_sizes: &[usize],
) {
    let frame_ticks_90k = samples_per_frame * 90_000 / CARRY_SAMPLE_RATE;
    let ts = audio_ts(stream_type, es, chunk_sizes, frame_ticks_90k);

    let (whole, disc) = observe(&ts, ts.len());
    assert_eq!(
        disc, 0,
        "{label}: a continuous stream raises no Discontinuity"
    );
    let missing: Vec<usize> = (0..es.frames.len())
        .filter(|&n| !whole.iter().any(|w| w.0 == es.frames[n][strip..]))
        .collect();
    assert_eq!(
        whole.len(),
        es.frames.len(),
        "{label}: every frame recovered, none dropped, none invented (missing {missing:?})"
    );
    for (n, (data, dts, pts, dur)) in whole.iter().enumerate() {
        assert_eq!(
            data,
            &es.frames[n][strip..],
            "{label}: frame {n} byte-exact"
        );
        // THE PTS RULE: a frame — a carried one included — sits at the
        // frame-exact cursor, i.e. the PTS of the PES in which its first
        // byte arrived plus the intrinsic durations of the frames before it.
        let want = CARRY_BASE_TRACK + n as i64 * samples_per_frame;
        assert_eq!(*dts, Some(want), "{label}: frame {n} dts");
        assert_eq!(*pts, Some(want), "{label}: frame {n} pts");
        assert_eq!(
            *dur,
            Some(samples_per_frame as u32),
            "{label}: frame {n} duration"
        );
    }

    // Batch entry point.
    let media = crate::collect::media_from_ts(&ts).expect("batch demux");
    let batch: Vec<_> = media.tracks[0]
        .samples
        .iter()
        .map(|s| {
            (
                s.data.to_vec(),
                s.timing.and_then(|t| t.dts()),
                s.timing.and_then(|t| t.pts()),
                s.timing.and_then(|t| t.duration()),
            )
        })
        .collect();
    assert_eq!(batch, whole, "{label}: batch == streaming");

    // Streaming, arbitrary feed splits: identical sample sequence.
    for chunk in [1usize, 7, 187, 188, 189, 1000] {
        let (got, d) = observe(&ts, chunk);
        assert_eq!((got, d), (whole.clone(), 0), "{label}: feed chunk {chunk}");
    }

    // TS muxer round trip: zero gaps.
    let ts2 = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
        .expect("remux to TS");
    let (again, disc2) = observe(&ts2, ts2.len());
    assert_eq!(disc2, 0, "{label}: remux has no Discontinuity");
    assert_eq!(again.len(), whole.len(), "{label}: remux frame count");
    for (n, (a, w)) in again.iter().zip(&whole).enumerate() {
        assert_eq!(a.0, w.0, "{label}: remux frame {n} bytes");
    }
    for pair in again.windows(2) {
        assert_eq!(
            pair[1].1.unwrap() - pair[0].1.unwrap(),
            samples_per_frame,
            "{label}: remux has no timeline gap"
        );
    }
}

#[test]
fn mp2_frames_straddling_pes_boundaries_are_all_recovered() {
    let es = audio_es((0..CARRY_FRAMES).map(mp2_frame).collect());
    let patterns: &[&[usize]] = &[
        &[2000], // multi-frame PES, misaligned
        &[577],  // each cut 1, 2, 3 ... bytes into the next header
        &[575],  // each cut 1, 2, 3 ... bytes before the next header
        &[574],
        &[573],
        &[576],      // frame-aligned (regression: nothing to carry)
        &[1000, 13], // irregular
        &[3],        // every PES, the first included, shorter than a header
        &[1],        // one byte per PES
    ];
    assert!(
        splits_inside_a_header(&es, &[577], 4),
        "the matrix must cut inside the 4-byte header"
    );
    for p in patterns {
        assert_carry_contract(
            &alloc::format!("mp2 {p:?}"),
            STREAM_TYPE_MPEG1_AUDIO,
            &es,
            0,
            MP2_SAMPLES,
            p,
        );
    }
}

#[test]
fn adts_frames_straddling_pes_boundaries_are_all_recovered() {
    let es = audio_es((0..CARRY_FRAMES).map(adts_frame).collect());
    let patterns: &[&[usize]] = &[
        &[2000],
        &[301],
        &[299],
        &[7],
        // PES shorter than a header, first PES included (config recovery
        // must join the header across PES boundaries):
        &[6],
        &[3],
        &[1],
        &[900, 17],
    ];
    assert!(
        splits_inside_a_header(&es, &[7], ADTS_HEADER_SIZE),
        "the matrix must cut inside the 7-byte header"
    );
    for p in patterns {
        assert_carry_contract(
            &alloc::format!("adts {p:?}"),
            STREAM_TYPE_AAC_ADTS,
            &es,
            ADTS_HEADER_SIZE,
            AAC_SAMPLES,
            p,
        );
    }
}

/// A hostile garbage payload costs one finding for the skipped run and
/// the frame walk stays linear in the bytes supplied.
#[test]
fn a_garbage_audio_payload_costs_one_finding() {
    let garbage = alloc::vec![0u8; 1 << 20];
    let mut findings = broadcast_bitstream::Findings::new();
    let split = split_frames_with_tail::<AdtsSync>(&garbage, &mut findings);
    assert!(split.frames().is_empty());
    assert_eq!(findings.len(), 1, "one skipped run, one finding");
}

/// The tail reported for carry: a whole header whose frame overruns, or a
/// 1..HEADER_LEN byte prefix of one; nothing when the buffer ends on a
/// frame boundary or in non-sync bytes.
#[test]
fn split_reports_the_unfinished_tail() {
    let (f0, f1) = (mp2_frame(1), mp2_frame(2));
    let mut buf = f0.clone();
    buf.extend_from_slice(&f1[..100]);
    let s = split_frames_with_tail::<MpegAudioSync>(
        &buf,
        &mut broadcast_bitstream::Findings::new(),
    );
    assert_eq!(s.frames().len(), 1);
    assert_eq!(s.tail_start(), f0.len(), "valid header, frame overruns");

    for k in 1..4 {
        let mut buf = f0.clone();
        buf.extend_from_slice(&f1[..k]);
        let s = split_frames_with_tail::<MpegAudioSync>(
            &buf,
            &mut broadcast_bitstream::Findings::new(),
        );
        assert_eq!(s.frames().len(), 1);
        assert_eq!(s.tail_start(), f0.len(), "{k}-byte header prefix is held");
    }
    let s =
        split_frames_with_tail::<MpegAudioSync>(&f0, &mut broadcast_bitstream::Findings::new());
    assert_eq!(s.tail_start(), f0.len(), "exact end: nothing to carry");
    let mut buf = f0.clone();
    buf.extend_from_slice(&[0x12, 0x34, 0x56]);
    let s = split_frames_with_tail::<MpegAudioSync>(
        &buf,
        &mut broadcast_bitstream::Findings::new(),
    );
    assert_eq!(
        s.tail_start(),
        buf.len(),
        "non-sync trailing bytes are not held"
    );
}

/// A false sync at the end of a PES must not swallow the real frames of the
/// next one: the carried "frame" is only accepted if a valid header follows
/// it.
#[test]
fn false_sync_tail_does_not_swallow_the_next_pes() {
    let frames: Vec<Vec<u8>> = (0..6).map(mp2_frame).collect();
    // PES 1: F0 F1 then a *valid-looking* header (claims 576 bytes) that is
    // really junk; PES 2: F2..F5, frame-aligned.
    let mut p1 = frames[0].clone();
    p1.extend_from_slice(&frames[1]);
    let mut junk = alloc::vec![0xFF, 0xFD, 0xA4, 0x00];
    junk.extend_from_slice(&body_bytes(99, 100));
    p1.extend_from_slice(&junk);
    let p2: Vec<u8> = frames[2..].concat();

    let mut ts = Vec::new();
    for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
        ts.extend_from_slice(&null_packet());
    }
    ts.extend_from_slice(&psi_section_packets(
        PAT_PID_UNDER_TEST,
        0,
        TABLE_ID_PAT,
        &pat_body(),
    ));
    ts.extend_from_slice(&psi_section_packets(
        PMT_PID_UNDER_TEST,
        0,
        TABLE_ID_PMT,
        &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_MPEG1_AUDIO),
    ));
    let mut cc = 0u8;
    for (k, p) in [(0i64, &p1), (2, &p2)] {
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + k * 2160,
            None,
            p,
        );
        let pk = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
        cc = cc.wrapping_add((pk.len() / TS_PACKET_SIZE) as u8);
        ts.extend_from_slice(&pk);
    }
    let (got, _) = observe(&ts, ts.len());
    let want: Vec<&Vec<u8>> = frames.iter().collect();
    assert_eq!(got.len(), want.len(), "all six real frames, junk discarded");
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(&g.0, *w);
    }
}

/// End of stream with a dangling partial frame: nothing is emitted for it.
#[test]
fn dangling_partial_frame_at_flush_emits_nothing() {
    let mut frames: Vec<Vec<u8>> = (0..5).map(mp2_frame).collect();
    let last = frames.pop().unwrap();
    let mut es = audio_es(frames.clone());
    es.es.extend_from_slice(&last[..300]); // truncated mid-frame
    let ts = audio_ts(STREAM_TYPE_MPEG1_AUDIO, &es, &[700], 2160);
    let (got, _) = observe(&ts, ts.len());
    assert_eq!(got.len(), 4, "the four complete frames only");
    for (g, w) in got.iter().zip(&frames) {
        assert_eq!(&g.0, w);
    }
}

/// Bytes lost to a continuity gap must not be welded onto the held tail:
/// whatever is emitted is a genuine frame, and the loss is bounded to the
/// damaged PES plus the one frame straddling into it.
#[test]
fn continuity_gap_drops_the_carry_and_emits_only_genuine_frames() {
    let es = audio_es((0..CARRY_FRAMES).map(mp2_frame).collect());
    let ts = audio_ts(STREAM_TYPE_MPEG1_AUDIO, &es, &[1000], 2160);
    // Remove one non-start ES packet from the middle of the stream.
    let mut kept = Vec::new();
    let mut removed = false;
    for (i, p) in ts.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let pid = (u16::from(p[1] & 0x1F) << 8) | u16::from(p[2]);
        if !removed && i > 12 && pid == ES_PID_UNDER_TEST.value() && p[1] & 0x40 == 0 {
            removed = true;
            continue;
        }
        kept.extend_from_slice(p);
    }
    assert!(removed);
    let (got, _) = observe(&kept, kept.len());
    let genuine: std::collections::HashSet<&Vec<u8>> = es.frames.iter().collect();
    for (i, g) in got.iter().enumerate() {
        assert!(genuine.contains(&g.0), "sample {i} is not a genuine frame");
    }
    assert!(
        got.len() < es.frames.len() && got.len() + 5 >= es.frames.len(),
        "loss bounded to the damaged PES (got {} of {})",
        got.len(),
        es.frames.len()
    );
}

/// Append `value` as `bits` bits MSB-first (ETSI TS 102 114 / 366 syntax
/// tables are all MSB-first bit fields).
fn put_bits(out: &mut Vec<u8>, nbits: &mut usize, value: u64, bits: usize) {
    for i in (0..bits).rev() {
        if (*nbits).is_multiple_of(8) {
            out.push(0);
        }
        let bit = ((value >> i) & 1) as u8;
        *out.last_mut().unwrap() |= bit << (7 - (*nbits % 8));
        *nbits += 1;
    }
}

/// AC-3 syncframe header + `body` filler bytes (ETSI TS 102 366 §4.3):
/// `syncword | crc1 | fscod(2) frmsizecod(6) | bsid=8 bsmod=0 acmod=2
/// dsurmod lfeon`. `fscod_frmsizecod` is the combined byte.
fn ac3_header(fscod_frmsizecod: u8, body: usize) -> Vec<u8> {
    let mut h = alloc::vec![0x0B, 0x77, 0x00, 0x00, fscod_frmsizecod];
    let mut n = h.len() * 8;
    put_bits(&mut h, &mut n, 8, 5); // bsid
    put_bits(&mut h, &mut n, 0, 3); // bsmod
    put_bits(&mut h, &mut n, 2, 3); // acmod = 2/0
    put_bits(&mut h, &mut n, 0, 2); // dsurmod
    put_bits(&mut h, &mut n, 0, 1); // lfeon
    h.extend_from_slice(&body_bytes(3, body));
    h
}

/// A whole AC-3 syncframe: `fscod 0` (48 kHz), `frmsizecod 0` (32 kbit/s,
/// 64 words = 128 bytes, Table 4.13), body made distinct by `n`.
fn ac3_frame(n: usize) -> Vec<u8> {
    let mut f = ac3_header(0x00, 0);
    let hdr = f.len();
    f.extend_from_slice(&body_bytes(n, 128 - hdr));
    assert_eq!(f.len(), 128);
    assert_eq!(
        Ac3SyncframeInfo::parse_at(&f, 0).unwrap().frame_len_bytes(),
        Some(128)
    );
    f
}

/// E-AC-3 independent-substream header (ETSI TS 102 366 Annex E §E.1.2.2):
/// `syncword | strmtyp=0 substreamid=0 frmsiz | fscod=0 numblkscod=3
/// acmod=2 lfeon=0 | bsid=16`, then `body` filler. Frame = `(frmsiz+1)*2` B.
fn eac3_header(frmsiz: u16, body: usize) -> Vec<u8> {
    let mut h = alloc::vec![0x0B, 0x77];
    let mut n = 16;
    put_bits(&mut h, &mut n, 0, 2); // strmtyp
    put_bits(&mut h, &mut n, 0, 3); // substreamid
    put_bits(&mut h, &mut n, frmsiz as u64, 11);
    put_bits(&mut h, &mut n, 0, 2); // fscod = 48 kHz
    put_bits(&mut h, &mut n, 3, 2); // numblkscod = 6 blocks
    put_bits(&mut h, &mut n, 2, 3); // acmod = 2/0
    put_bits(&mut h, &mut n, 0, 1); // lfeon
    put_bits(&mut h, &mut n, 16, 5); // bsid
    h.extend_from_slice(&body_bytes(4, body));
    h
}

/// A whole E-AC-3 syncframe of 128 bytes (`frmsiz = 63`), body varies by `n`.
fn eac3_frame(n: usize) -> Vec<u8> {
    let mut f = eac3_header(63, 0);
    let hdr = f.len();
    f.extend_from_slice(&body_bytes(n, 128 - hdr));
    assert_eq!(f.len(), 128);
    let info = Ec3SyncframeInfo::parse_at(&f, 0).unwrap();
    assert_eq!((info.frmsiz() as usize + 1) * 2, 128);
    assert_eq!(info.samples_per_frame(), 1536);
    f
}

/// DTS core frame header (ETSI TS 102 114 Table 5-1; private/specs-verified/mpeg/transmux/codec/
/// dts-core-frame.md): `SYNC | FTYPE=1 SHORT=31 CPF=0 NBLKS=15 FSIZE |
/// AMODE=2 SFREQ=13 RATE=15 | FixedBit..HFLAG=0`, then `body` filler.
/// A frame is `FSIZE + 1` bytes and decodes `32 * (NBLKS + 1)` = 512 samples.
fn dts_header(fsize: u16, body: usize) -> Vec<u8> {
    let mut h = DTS_CORE_SYNC_WORD.to_be_bytes().to_vec();
    let mut n = 32;
    put_bits(&mut h, &mut n, 1, 1); // FTYPE: normal frame
    put_bits(&mut h, &mut n, 31, 5); // SHORT
    put_bits(&mut h, &mut n, 0, 1); // CPF
    put_bits(&mut h, &mut n, 15, 7); // NBLKS
    put_bits(&mut h, &mut n, fsize as u64, 14);
    put_bits(&mut h, &mut n, 2, 6); // AMODE: 2 channels (A + B)
    put_bits(&mut h, &mut n, 13, 4); // SFREQ: 48 kHz
    put_bits(&mut h, &mut n, 15, 5); // RATE
    put_bits(&mut h, &mut n, 0, 1); // FixedBit
    put_bits(&mut h, &mut n, 0, 1); // DYNF
    put_bits(&mut h, &mut n, 0, 1); // TIMEF
    put_bits(&mut h, &mut n, 0, 1); // AUXF
    put_bits(&mut h, &mut n, 0, 1); // HDCD
    put_bits(&mut h, &mut n, 0, 3); // EXT_AUDIO_ID
    put_bits(&mut h, &mut n, 0, 1); // EXT_AUDIO
    put_bits(&mut h, &mut n, 0, 1); // ASPF
    put_bits(&mut h, &mut n, 0, 2); // LFF: no LFE
    put_bits(&mut h, &mut n, 0, 1); // HFLAG
    h.extend_from_slice(&body_bytes(5, body));
    h
}

/// A whole DTS core frame of 512 bytes (`FSIZE = 511`).
fn dts_frame(n: usize) -> Vec<u8> {
    let mut f = dts_header(511, 0);
    let hdr = f.len();
    f.extend_from_slice(&body_bytes(n, 512 - hdr));
    assert_eq!(f.len(), 512);
    let info = DtsCoreFrameInfo::parse_at(&f, 0).unwrap();
    assert_eq!(
        (
            info.frame_size(),
            info.samples_per_frame(),
            info.sample_rate()
        ),
        (512, 512, 48_000)
    );
    f
}

#[test]
fn ac3_frames_straddling_pes_boundaries_are_all_recovered() {
    let es = audio_es((0..CARRY_FRAMES).map(ac3_frame).collect());
    for p in [
        &[2000][..],
        &[129],
        &[127],
        &[7],
        &[4],
        &[3],
        &[1],
        &[300, 13],
    ] {
        assert_carry_contract(
            &alloc::format!("ac3 {p:?}"),
            STREAM_TYPE_AC3,
            &es,
            0,
            1536,
            p,
        );
    }
}

#[test]
fn eac3_frames_straddling_pes_boundaries_are_all_recovered() {
    let es = audio_es((0..CARRY_FRAMES).map(eac3_frame).collect());
    for p in [
        &[2000][..],
        &[129],
        &[127],
        &[7],
        &[4],
        &[3],
        &[1],
        &[300, 13],
    ] {
        assert_carry_contract(
            &alloc::format!("eac3 {p:?}"),
            STREAM_TYPE_EAC3,
            &es,
            0,
            1536,
            p,
        );
    }
}

// ── E-AC-3 dependent substreams across PES boundaries (issue #1186) ────
//
// PROVENANCE: no real E-AC-3 capture with dependent substreams exists on
// this machine or in the repo (`ac3.rs::seven_one_eac3_es` documents that
// the bundled Dolby captures are 5.1 and ffmpeg's `eac3` encoder cannot
// emit above 5.1). The independent frames below are therefore REAL (the
// committed `fixtures/ts/dolby/eac3.ts` capture's own frames) where
// marked; the dependent frame is built from the ETSI TS 102 366 §E.1.2.2
// `bsi()` syntax (strmtyp 1, `chanmap` Lrs/Rrs + Cs per Table E.1.4), and
// §E.1.3.1.2 ("Dependent substreams shall immediately follow the
// independent substream with which they are associated") is the rule
// under test.

/// Dependent-substream syncframe of 64 bytes (`frmsiz = 31`): `syncword |
/// strmtyp=1 substreamid=0 frmsiz | fscod=0 numblkscod=3 acmod=2 lfeon=0 |
/// bsid=16 | dialnorm compre chanmape=1 chanmap | mixmdate=0 infomdate=0`
/// (§E.1.2.2), filler body varying by `n`.
fn eac3_dependent_frame(n: usize) -> Vec<u8> {
    eac3_dependent_frame_sized(n, 64)
}

/// [`eac3_dependent_frame`] of `len` bytes (`frmsiz = len / 2 - 1`).
fn eac3_dependent_frame_sized(n: usize, len: usize) -> Vec<u8> {
    let mut h = alloc::vec![0x0B, 0x77];
    let mut nb = 16;
    put_bits(&mut h, &mut nb, 1, 2); // strmtyp = dependent
    put_bits(&mut h, &mut nb, 0, 3); // substreamid (dependent substreams are numbered from 0)
    put_bits(&mut h, &mut nb, (len / 2 - 1) as u64, 11); // frmsiz
    put_bits(&mut h, &mut nb, 0, 2); // fscod
    put_bits(&mut h, &mut nb, 3, 2); // numblkscod
    put_bits(&mut h, &mut nb, 2, 3); // acmod
    put_bits(&mut h, &mut nb, 0, 1); // lfeon
    put_bits(&mut h, &mut nb, 16, 5); // bsid
    put_bits(&mut h, &mut nb, 31, 5); // dialnorm
    put_bits(&mut h, &mut nb, 0, 1); // compre
    put_bits(&mut h, &mut nb, 1, 1); // chanmape
    // Table E.1.4 bits 6 (Lrs/Rrs) and 7 (Cs), bit 0 = MSB.
    put_bits(&mut h, &mut nb, (1 << 9) | (1 << 8), 16); // chanmap
    put_bits(&mut h, &mut nb, 0, 1); // mixmdate
    put_bits(&mut h, &mut nb, 0, 1); // infomdate
    let hdr = h.len();
    h.extend_from_slice(&body_bytes(n + 1000, len - hdr));
    assert_eq!(h.len(), len);
    // Every real frame carries a valid `crc2` (§E.2.2), and the probe
    // chooses frames by it.
    test_harness::ac3::stamp_crc2(&mut h);
    let info = Ec3SyncframeInfo::parse_at(&h, 0).unwrap();
    assert_eq!(info.strmtyp(), EAC3_STRMTYP_DEPENDENT);
    h
}

/// `n` access units of `independent(i) ++ eac3_dependent_frame(i)`.
fn eac3_aus(independent: impl Fn(usize) -> Vec<u8>, n: usize) -> AudioEs {
    audio_es(
        (0..n)
            .map(|i| [independent(i), eac3_dependent_frame(i)].concat())
            .collect(),
    )
}

/// The real independent frames of the committed Dolby E-AC-3 capture.
fn real_eac3_independent_frames() -> Vec<Vec<u8>> {
    let path = test_fixtures::path("ts/dolby/eac3.ts");
    let ts = std::fs::read(path).expect("committed Dolby E-AC-3 capture");
    let media = crate::collect::media_from_ts(&ts).expect("demux real E-AC-3");
    media.tracks[0]
        .samples
        .iter()
        .map(|s| s.data.to_vec())
        .collect()
}

/// PES sizes that put a boundary at every `split` bytes into an access unit
/// of `au_len`: first PES = `split` bytes, then whole-AU strides.
fn boundary_sizes(split: usize, au_len: usize) -> Vec<usize> {
    let mut v = alloc::vec![split];
    v.extend(core::iter::repeat_n(au_len, 64));
    v
}

/// Config of the first track of `ts`.
fn first_track_config(ts: &[u8]) -> CodecConfig {
    let media = crate::collect::media_from_ts(ts).expect("demux");
    media.tracks[0].spec.config.clone()
}

#[test]
fn eac3_dependent_substream_starting_a_pes_joins_its_access_unit() {
    let es = eac3_aus(eac3_frame, 12);
    let au_len = es.frames[0].len();
    // 128 = the boundary falls exactly between the independent frame and
    // its dependent frame, so the dependent frame STARTS a PES — the
    // reported defect. The others cut inside the dependent frame's header
    // and body, or at the access-unit boundary itself.
    for split in [128usize, 129, 131, 133, 140, 190, 192, 100, 5, au_len] {
        assert_carry_contract(
            &alloc::format!("eac3+dep split {split}"),
            STREAM_TYPE_EAC3,
            &es,
            0,
            1536,
            &boundary_sizes(split, au_len),
        );
    }
    // Boundaries everywhere, not aligned to anything.
    for p in [&[1usize][..], &[7], &[300, 13], &[1000]] {
        assert_carry_contract(
            &alloc::format!("eac3+dep {p:?}"),
            STREAM_TYPE_EAC3,
            &es,
            0,
            1536,
            p,
        );
    }
}

/// A dependent substream whose independent frame never arrived (the
/// stream, or the PES after a gap, starts on it) is dropped instead of
/// being emitted as a sample of its own with an independent frame's
/// duration - which also shifted every following timestamp by one frame.
#[test]
fn eac3_orphan_dependent_at_stream_start_is_dropped() {
    let real = real_eac3_independent_frames();
    const REAL_RATE: i64 = 44_100;
    let aus = eac3_aus(|i| real[i % real.len()].clone(), 8);
    // The ES starts with a dependent frame (its independent frame is lost).
    let mut frames = alloc::vec![eac3_dependent_frame(99)];
    frames.extend(aus.frames.iter().cloned());
    let es = audio_es(frames);
    let ts = audio_ts(
        STREAM_TYPE_EAC3,
        &es,
        &[usize::MAX],
        1536 * 90_000 / REAL_RATE,
    );
    let (samples, disc) = observe(&ts, ts.len());
    assert_eq!(disc, 0);
    assert_eq!(
        samples.len(),
        aus.frames.len(),
        "the orphan must not be a sample of its own"
    );
    for (n, (data, dts, _, dur)) in samples.iter().enumerate() {
        assert_eq!(data, &aus.frames[n], "AU {n} byte-exact");
        assert_eq!(*dur, Some(1536));
        assert_eq!(*dts, Some(samples[0].1.unwrap() + n as i64 * 1536));
    }
}

#[test]
fn eac3_real_independent_frames_with_dependents_join_across_pes() {
    let real = real_eac3_independent_frames();
    assert!(real.len() >= 12, "the real capture carries many frames");
    // The capture is 44.1 kHz (fscod 1), 1536 samples per frame.
    const REAL_RATE: i64 = 44_100;
    let es = eac3_aus(|i| real[i % real.len()].clone(), 12);
    let ind_len = real[0].len();
    for split in [ind_len, ind_len + 3, ind_len + 40] {
        let ts = audio_ts(
            STREAM_TYPE_EAC3,
            &es,
            &boundary_sizes(split, es.frames[0].len()),
            1536 * 90_000 / REAL_RATE,
        );
        let (samples, disc) = observe(&ts, ts.len());
        assert_eq!(disc, 0, "split {split}: no Discontinuity");
        assert_eq!(
            samples.len(),
            es.frames.len(),
            "split {split}: one sample per access unit — the dependent frame that starts a PES is NOT its own sample"
        );
        for (n, (data, dts, _, dur)) in samples.iter().enumerate() {
            assert_eq!(data, &es.frames[n], "split {split}: AU {n} byte-exact");
            assert_eq!(*dur, Some(1536));
            assert_eq!(*dts, Some(samples[0].1.unwrap() + n as i64 * 1536));
        }
        let CodecConfig::Eac3 { config, .. } = first_track_config(&ts) else {
            panic!("E-AC-3 track expected");
        };
        assert!(
            config.substreams[0].chan_loc.is_some(),
            "dec3 carries the dependent substream"
        );
    }
}

/// Config recovery needs the WHOLE first access unit: a PES that ends right
/// after the independent frame must not yield a `dec3` without the
/// dependent substream (it signalled 5.1 for a 7.1 stream).
#[test]
fn eac3_config_recovery_waits_for_the_dependent_substream() {
    let es = eac3_aus(eac3_frame, 8);
    let au_len = es.frames[0].len();
    for split in [128usize, 131, 190] {
        let ts = audio_ts(
            STREAM_TYPE_EAC3,
            &es,
            &boundary_sizes(split, au_len),
            1536 * 90_000 / CARRY_SAMPLE_RATE,
        );
        let CodecConfig::Eac3 { config, .. } = first_track_config(&ts) else {
            panic!("E-AC-3 track expected");
        };
        let s0 = &config.substreams[0];
        assert!(
            s0.chan_loc.is_some() && s0.num_dep_sub == 1,
            "split {split}: dec3 must describe the dependent substream, got {config:?}"
        );
        assert_eq!(s0.chan_loc, Some(0b110), "Lrs/Rrs + Cs");
    }
}

/// End of input is the only thing that completes a one-access-unit stream:
/// it must still resolve (with its dependent substream) and its sample must
/// be emitted (it is held back for a dependent that never comes).
#[test]
fn eac3_single_access_unit_stream_resolves_at_end_of_input() {
    let es = eac3_aus(eac3_frame, 1);
    let au_len = es.frames[0].len();
    let ts = audio_ts(
        STREAM_TYPE_EAC3,
        &es,
        &boundary_sizes(128, au_len),
        1536 * 90_000 / CARRY_SAMPLE_RATE,
    );
    let media = crate::collect::media_from_ts(&ts).expect("demux");
    let CodecConfig::Eac3 { config, .. } = &media.tracks[0].spec.config else {
        panic!("E-AC-3 track expected");
    };
    assert!(config.substreams[0].chan_loc.is_some());
    assert_eq!(media.tracks[0].samples.len(), 1);
    assert_eq!(&media.tracks[0].samples[0].data[..], &es.frames[0][..]);
}

/// Streams with NO dependent substreams are untouched: nothing is held
/// back, so every sample is emitted as the PES arrives (real capture).
#[test]
fn eac3_without_dependents_emits_each_access_unit_immediately() {
    let real = real_eac3_independent_frames();
    let ts = std::fs::read(test_fixtures::path("ts/dolby/eac3.ts")).unwrap();
    let mut d = StreamingTsDemux::new(test_limits());
    let mut got = 0usize;
    for c in ts.chunks(188) {
        d.feed(c).expect("valid timing");
        while let Some(e) = d.poll_event() {
            got += usize::from(matches!(e, DemuxEvent::Sample { .. }));
        }
    }
    // Before finish(): all but the last PES's frames are out already, and
    // the count is within one PES of the total (no frame withheld).
    assert!(
        got + 8 >= real.len(),
        "no per-PES hold-back without dependents: {got} of {}",
        real.len()
    );
}

#[test]
fn dts_frames_straddling_pes_boundaries_are_all_recovered() {
    let es = audio_es((0..CARRY_FRAMES).map(dts_frame).collect());
    for p in [
        &[3000][..],
        &[513],
        &[511],
        &[11],
        &[7],
        &[4],
        &[3],
        &[1],
        &[600, 13],
    ] {
        assert_carry_contract(
            &alloc::format!("dts {p:?}"),
            STREAM_TYPE_DTS_82,
            &es,
            0,
            512,
            p,
        );
    }
}

/// Current carry length of the audio PID, if it is a live audio track.
fn carry_len(d: &StreamingTsDemux) -> Option<usize> {
    match d.streams.get(&ES_PID_UNDER_TEST)?.track.as_ref()? {
        TrackState::Live(live) => match &live.kind {
            LiveKind::Audio { anchor, .. } => Some(anchor.carry.len()),
            _ => None,
        },
        _ => None,
    }
}

/// Hostile input must not grow the carry: a header claiming the largest
/// frame, then PES after PES of junk that never completes it, keeps the
/// held bytes under one frame's worth ([`AUDIO_CARRY_MAX_BYTES`]) at every
/// step — while proving the carry was genuinely exercised.
#[test]
fn carry_is_bounded_under_hostile_input() {
    // (label, stream type, valid warm-up frames, header claiming the
    // maximum frame, claimed length)
    let adts_max = {
        let mut h = broadcast_bitstream::aac_asc::build_adts_header(1, 3, 2, 8191).to_vec();
        h.extend_from_slice(&body_bytes(7, 40));
        h
    };
    // Layer II 384 kbit/s @ 32 kHz: the largest MPEG audio frame, 1728 B.
    let mp2_max = {
        let mut h = alloc::vec![0xFF, 0xFD, 0xE8, 0x00];
        h.extend_from_slice(&body_bytes(8, 40));
        h
    };
    type HostileCase<'a> = (&'a str, u8, Vec<Vec<u8>>, Vec<u8>, usize);
    let cases: [HostileCase; 5] = [
        (
            "ac3",
            STREAM_TYPE_AC3,
            (0..4).map(ac3_frame).collect(),
            ac3_header(0xA5, 40),
            3840,
        ),
        (
            "eac3",
            STREAM_TYPE_EAC3,
            (0..4).map(eac3_frame).collect(),
            eac3_header(2047, 40),
            4096,
        ),
        (
            "dts",
            STREAM_TYPE_DTS_82,
            (0..4).map(dts_frame).collect(),
            dts_header(16_383, 40),
            16_384,
        ),
        (
            "adts",
            STREAM_TYPE_AAC_ADTS,
            (0..4).map(adts_frame).collect(),
            adts_max,
            8191,
        ),
        (
            "mp2",
            STREAM_TYPE_MPEG1_AUDIO,
            (0..4).map(mp2_frame).collect(),
            mp2_max,
            1728,
        ),
    ];
    for (label, stream_type, warm, header, claimed) in cases {
        assert!(claimed <= AUDIO_CARRY_MAX_BYTES);
        let mut ts = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            ts.extend_from_slice(&null_packet());
        }
        ts.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        ts.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, stream_type),
        ));
        let mut cc = 0u8;
        let mut push = |ts: &mut Vec<u8>, payload: &[u8]| {
            let pes = pes_packet_untimed(ES_STREAM_ID_MPEG_AUDIO, payload);
            let pk = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((pk.len() / TS_PACKET_SIZE) as u8);
            ts.extend_from_slice(&pk);
        };
        push(&mut ts, &warm.concat());
        push(&mut ts, &header);
        for i in 0..4000 {
            push(&mut ts, &body_bytes(1000 + i, 60));
        }

        let mut d = StreamingTsDemux::new(test_limits());
        let mut max_carry = 0usize;
        for c in ts.chunks(TS_PACKET_SIZE) {
            d.feed(c).expect("valid timing");
            let n = carry_len(&d).unwrap_or(0);
            assert!(
                n <= AUDIO_CARRY_MAX_BYTES,
                "{label}: carry {n} exceeds the one-frame bound"
            );
            assert!(
                n < claimed.max(4),
                "{label}: carry {n} >= claimed frame {claimed}"
            );
            max_carry = max_carry.max(n);
        }
        d.finish().expect("valid timing");
        assert!(
            max_carry > 40,
            "{label}: the hostile tail must have actually been carried (max {max_carry})"
        );
    }
}

/// Audit #2459: `feed_pes_bounded` kept its own `pes_bytes` counter next
/// to `PesAssembler`'s buffer, and the two drifted on the `unattributed`
/// replay path — whole TS packets are replayed there, so the assembler can
/// start a unit from a continuation the counter never saw begin, and the
/// caller's PES unit cap stops the buffer the same way for every caller.
/// The reassembler's length is the one answer, and it is what the cap
/// reads.
#[test]
fn the_pre_pmt_replay_caps_a_pes_with_the_assembler_floor() {
    const PMT_PID: Pid = Pid::from_const(0x1000);
    const ES_PID: Pid = Pid::from_const(0x1100);
    let mut demux = StreamingTsDemux::new(TsDemuxLimits {
        max_pes_unit_bytes: TEST_PES_CAP_NZ,
        ..test_limits()
    });
    let pmt = psi_section_packets(PMT_PID, 0, 0x02, &pmt_body(ES_PID, 0x1B));
    // No PAT yet: these payloads land in `unattributed`, and the lead is a
    // continuation so the unit really starts mid-stream.
    let mut frames = Vec::new();
    frames.push((false, alloc::vec![0xBB; TS_PACKET_SIZE - 4]));
    frames.push((true, unbounded_pes(ES_STREAM_ID_AUDIO, &[0xAA; 16])));
    const HEADROOM: usize = 8;
    let fill = (TEST_PES_CAP + MAX_UNATTRIBUTED_BYTES) / (TS_PACKET_SIZE - 4) + HEADROOM;
    for _ in 0..fill {
        frames.push((false, alloc::vec![0xBB; TS_PACKET_SIZE - 4]));
    }
    let mut cc: u8 = 0;
    for (pusi, payload) in &frames {
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = ((ES_PID.value() >> 8) as u8 & PID_HI_MASK) | if *pusi { 0x40 } else { 0 };
        pkt[2] = (ES_PID.value() & 0xFF) as u8;
        pkt[3] = 0x10 | cc;
        cc = cc.wrapping_add(1);
        pkt[4..4 + payload.len()].copy_from_slice(payload);
        demux.feed(&pkt).expect("valid timing");
    }
    demux
        .feed(&psi_section_packets(
            Pid::from_const(0),
            0,
            0x00,
            &pat_body(),
        ))
        .expect("valid timing");
    demux.feed(&pmt).expect("valid timing"); // the replay runs now
    let held = match demux.streams.get(&ES_PID).map(|s| &s.carrier) {
        Some(Carrier::Pes(a)) => a.len(),
        _ => 0,
    };
    assert!(
        held <= TEST_PES_CAP,
        "the replayed PES must not be held past the cap (held {held})"
    );
}

