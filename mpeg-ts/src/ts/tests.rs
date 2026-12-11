use super::*;

#[test]
fn payload_range_never_panics_for_any_adaptation_field_length() {
    for control in 0u8..=3 {
        for length in 0u8..=u8::MAX {
            let mut raw = [0xFFu8; TS_PACKET_SIZE];
            raw[0] = TS_SYNC_BYTE;
            raw[1] = 0;
            raw[2] = 0;
            raw[3] = control << 4;
            raw[4] = length;
            if let Some(range) = payload_range(&raw) {
                assert!(range.start < range.end && range.end <= TS_PACKET_SIZE);
            }
        }
    }
}

#[test]
fn payload_range_follows_adaptation_field_control() {
    let mut raw = [0u8; TS_PACKET_SIZE];
    raw[0] = TS_SYNC_BYTE;
    raw[3] = 0x10;
    assert_eq!(payload_range(&raw), Some(4..TS_PACKET_SIZE));
    raw[3] = 0x20;
    assert_eq!(payload_range(&raw), None);
    raw[3] = 0x30;
    raw[4] = 7;
    assert_eq!(payload_range(&raw), Some(12..TS_PACKET_SIZE));
    raw[4] = 183;
    assert_eq!(payload_range(&raw), None);
    raw[4] = 0;
    assert_eq!(payload_range(&raw), Some(5..TS_PACKET_SIZE));
    raw[3] = 0x00;
    assert_eq!(payload_range(&raw), None);
}

#[test]
fn payload_range_agrees_with_the_parsed_payload() {
    let mut raw = [0x55u8; TS_PACKET_SIZE];
    raw[0] = TS_SYNC_BYTE;
    for control in [0x10u8, 0x20, 0x30] {
        for af_len in [0u8, 1, 50, 182, 183, 184, 255] {
            raw[3] = control;
            raw[4] = af_len;
            let parsed = TsPacket::parse(&raw).expect("sync byte present");
            let expected = parsed
                .payload
                .map(|p| TS_PACKET_SIZE - p.len()..TS_PACKET_SIZE);
            assert_eq!(payload_range(&raw), expected, "{control:#x}/{af_len}");
        }
    }
}

fn cc(v: u8) -> ContinuityCounter {
    ContinuityCounter::try_new(v).expect("4-bit counter")
}
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

/// Helper: construct a minimal 188-byte TS packet buffer with given header flags and payload.
fn make_packet(b1: u8, b2: u8, b3: u8, payload_data: &[u8]) -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0u8; TS_PACKET_SIZE];
    pkt[0] = TS_SYNC_BYTE;
    pkt[1] = b1;
    pkt[2] = b2;
    pkt[3] = b3;
    let payload_start = 4;
    let end = (payload_start + payload_data.len()).min(TS_PACKET_SIZE);
    let len = (end - payload_start).min(payload_data.len());
    pkt[payload_start..payload_start + len].copy_from_slice(&payload_data[..len]);
    pkt
}

#[test]
fn parse_rejects_non_0x47_sync_byte() {
    let mut pkt = [0u8; TS_PACKET_SIZE];
    pkt[0] = 0x46; // wrong sync byte
    let err = TsPacket::parse(&pkt).unwrap_err();
    match err {
        Error::InvalidSync(e) => assert_eq!(e.found, 0x46),
        other => panic!("expected InvalidSyncByte, got {other:?}"),
    }
}

#[test]
fn ts_header_round_trip() {
    // struct → serialize → parse must reproduce the header (the project's
    // symmetric Parse/Serialize invariant) across flag/field combinations.
    let cases = [
        TsHeader {
            tei: false,
            pusi: true,
            pid: Pid::from_const(0x0000),
            scrambling: ScramblingControl::NotScrambled,
            adaptation_field_control: AdaptationFieldControl::PayloadOnly,
            continuity_counter: ContinuityCounter::ZERO,
        },
        TsHeader {
            tei: true,
            pusi: false,
            pid: Pid::from_const(0x1FFF),
            scrambling: ScramblingControl::OddKey,
            adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
            continuity_counter: ContinuityCounter::try_new(0x0F).expect("4-bit counter"),
        },
        TsHeader {
            tei: false,
            pusi: false,
            pid: Pid::from_const(0x0100),
            scrambling: ScramblingControl::EvenKey,
            adaptation_field_control: AdaptationFieldControl::AdaptationOnly,
            continuity_counter: ContinuityCounter::try_new(7).expect("4-bit counter"),
        },
    ];
    for h in cases {
        let mut buf = [0u8; 4];
        assert_eq!(h.serialize_into(&mut buf).unwrap(), 4);
        assert_eq!(TsHeader::parse(&buf).unwrap(), h, "round-trip mismatch");
    }
}

#[test]
fn parse_extracts_pid_and_continuity_counter() {
    // PID = 0x1234 → upper 5 bits = 0x12, lower 8 bits = 0x34
    // CC = 5 → 0x05
    // b1 bits: [tei:1][pusi:1][pid_hi:5]
    // pid_hi = 0x12 = 0b00100_10 → bits 5..=1 = 0x12
    // b1 = 0b00_010010 = 0x12 (no tei, no pusi)
    let pkt = make_packet(0x12, 0x34, 0x05, &[]);
    let pkt = TsPacket::parse(&pkt).unwrap();
    assert_eq!(pkt.header.pid, Pid::from_const(0x1234));
    assert_eq!(pkt.header.continuity_counter.value(), 5);
}

#[test]
fn payload_unit_start_indicator_flag_extracted() {
    // b1 = 0x40 → pusi = true (bit 6 set, no tei, no pid bits)
    let pkt1 = make_packet(0x40, 0x00, 0x00, &[]);
    let pkt1 = TsPacket::parse(&pkt1).unwrap();
    assert!(pkt1.header.pusi);

    // b1 = 0x00 → pusi = false
    let pkt2 = make_packet(0x00, 0x00, 0x00, &[]);
    let pkt2 = TsPacket::parse(&pkt2).unwrap();
    assert!(!pkt2.header.pusi);
}

/// Build a PSI-carrying TS payload: `pointer_field` byte followed by
/// (optionally) some tail of a previous section, followed by a fresh
/// section. `pointer_field` is the number of bytes of the previous
/// section that precede the new one (per ETSI EN 300 468 §5.1.4).
fn build_pusi_payload(pointer_field: u8, previous_tail: &[u8], section: &[u8]) -> Vec<u8> {
    assert_eq!(pointer_field as usize, previous_tail.len());
    let mut v = Vec::with_capacity(1 + previous_tail.len() + section.len());
    v.push(pointer_field);
    v.extend_from_slice(previous_tail);
    v.extend_from_slice(section);
    v
}

// The reassembler tests below feed raw payload slices directly to
// `feed()` rather than wrapping them in 188-byte TS packets. This avoids
// the TS stuffing-byte tail (0xFF padding) bleeding into the reassembled
// section and keeps the assertions exact.

#[test]
fn reassembler_accumulates_multi_packet_section() {
    // 200-byte section that spans two payload slices.
    let body = vec![0xAAu8; 197];
    let section = test_fixtures::psi::short_section(0x02, &body);
    assert_eq!(section.len(), 200);

    let first_chunk = 100;
    let payload1 = build_pusi_payload(0, &[], &section[..first_chunk]);
    let payload2 = section[first_chunk..].to_vec();

    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload1, true);
    reasm.feed(&payload2, false);

    let out = reasm.pop_section().expect("section should be ready");
    assert_eq!(out.len(), 200);
    assert_eq!(out.as_ref(), &section[..]);
}

#[test]
fn reassembler_yields_complete_section_once_length_satisfied() {
    // 1-byte-body section: table_id=0x42, section_length=1, total=4 bytes.
    let section = test_fixtures::psi::short_section(0x42, &[0xAA]);
    assert_eq!(section.len(), 4);
    let payload = build_pusi_payload(0, &[], &section);

    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload, true);

    let out = reasm
        .pop_section()
        .expect("single-packet section should pop");
    assert_eq!(out.as_ref(), &section[..]);
}

/// A 12-bit `section_length` declaring the maximum may not make the
/// reassembler hold or reserve more than the bytes actually fed: the
/// buffer grows one fed payload at a time, capped by `MAX_SECTION_SIZE`.
#[test]
fn a_maximum_section_length_holds_only_the_bytes_supplied() {
    // table_id, section_syntax_indicator=1, section_length=0xFFF.
    let head = [0x00u8, 0xB0, 0xFF, 0x00, 0x00];
    let payload = build_pusi_payload(0, &[], &head);
    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload, true);
    assert_eq!(reasm.len(), head.len(), "only the bytes fed");
    assert!(reasm.pop_section().is_none(), "the section is incomplete");

    let continuation = [0xAAu8; 16];
    reasm.feed(&continuation, false);
    assert_eq!(reasm.len(), head.len() + continuation.len());
    assert!(reasm.len() <= MAX_SECTION_SIZE);
}

#[test]
fn reassembler_extracts_all_concatenated_sections_in_one_payload() {
    // Issue #29: a single PUSI payload packing three complete short
    // sections after the pointer_field. All three must be queued — the
    // old `feed` stopped after the first and the rest were silently lost
    // (the CAS/EMM data-loss bug: SHARED EMMs landing as the 2nd+ section).
    let s1 = test_fixtures::psi::short_section(0x42, &[0x11, 0x22]); // 5 bytes
    let s2 = test_fixtures::psi::short_section(0x46, &[0x33]); // 4 bytes
    let s3 = test_fixtures::psi::short_section(0x4A, &[0x44, 0x55, 0x66]); // 6 bytes

    let mut concat = Vec::new();
    concat.extend_from_slice(&s1);
    concat.extend_from_slice(&s2);
    concat.extend_from_slice(&s3);
    let payload = build_pusi_payload(0, &[], &concat);

    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload, true);

    // Consumers must drain with a loop, not a single `if let`.
    let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
    assert_eq!(got.len(), 3, "all three concatenated sections must pop");
    assert_eq!(got[0].as_ref(), &s1[..]);
    assert_eq!(got[1].as_ref(), &s2[..]);
    assert_eq!(got[2].as_ref(), &s3[..]);
}

#[test]
fn reassembler_stops_at_stuffing_after_concatenated_sections() {
    // Two sections then 0xFF stuffing fill — the stuffing must not be
    // mistaken for a section header (0xFF table_id) nor leak into a
    // section; both real sections still pop.
    let s1 = test_fixtures::psi::short_section(0x42, &[0xAA]); // 4 bytes
    let s2 = test_fixtures::psi::short_section(0x46, &[0xBB, 0xCC]); // 5 bytes
    let mut concat = Vec::new();
    concat.extend_from_slice(&s1);
    concat.extend_from_slice(&s2);
    concat.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // stuffing tail
    let payload = build_pusi_payload(0, &[], &concat);

    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload, true);

    let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].as_ref(), &s1[..]);
    assert_eq!(got[1].as_ref(), &s2[..]);
    assert!(
        reasm.is_empty(),
        "stuffing tail must be discarded, not buffered"
    );
}

#[test]
fn reassembler_concatenated_then_spanning_tail() {
    // One complete section followed by the head of a second that spans
    // into a continuation packet: first pops immediately, second pops
    // once the continuation arrives.
    let s1 = test_fixtures::psi::short_section(0x42, &[0x01, 0x02]); // 5 bytes
    let s2 = test_fixtures::psi::short_section(0x46, &[0x09u8; 60]); // 63 bytes
    let split = 30;

    let mut head = Vec::new();
    head.extend_from_slice(&s1);
    head.extend_from_slice(&s2[..split]);
    let payload1 = build_pusi_payload(0, &[], &head);
    let payload2 = s2[split..].to_vec();

    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload1, true);
    let first = reasm.pop_section().expect("first section pops at once");
    assert_eq!(first.as_ref(), &s1[..]);
    assert!(reasm.pop_section().is_none(), "second is still partial");

    reasm.feed(&payload2, false);
    let second = reasm.pop_section().expect("second pops after continuation");
    assert_eq!(second.as_ref(), &s2[..]);
}

#[test]
fn reassembler_completes_section_spanning_into_pusi_packet() {
    // Issue #29 (second case): a section starts late in packet A and spills
    // into packet B, but B is itself PUSI=1 because new sections begin in it.
    // B's pointer_field = the count of leading tail bytes belonging to the
    // section from A. Those bytes MUST complete A's section before new
    // sections start. 3.1.1 cleared buf + skipped them → the spanning
    // section was lost (the SHARED EMM the smartcard needed).
    let spanning = test_fixtures::psi::short_section(0x42, &[0x5Au8; 62]); // 65 bytes
    let head = 41;
    let tail = &spanning[head..]; // 24 bytes — lands in packet B
    assert_eq!(tail.len(), 24);

    // New section that begins in packet B after the spanning tail.
    let next = test_fixtures::psi::short_section(0x46, &[0x77, 0x88]); // 5 bytes

    // Packet A (PUSI): pointer 0, then the 41-byte head (incomplete).
    let payload_a = build_pusi_payload(0, &[], &spanning[..head]);
    // Packet B (PUSI): pointer = 24 (tail of A's section), then `next`.
    let payload_b = build_pusi_payload(24, tail, &next);

    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload_a, true);
    assert!(reasm.pop_section().is_none(), "head alone is incomplete");

    reasm.feed(&payload_b, true);
    let got: Vec<_> = core::iter::from_fn(|| reasm.pop_section()).collect();
    assert_eq!(got.len(), 2, "spanning section + new section must both pop");
    assert_eq!(
        got[0].as_ref(),
        &spanning[..],
        "spanning section completed from B's pointer tail"
    );
    assert_eq!(got[1].as_ref(), &next[..]);
}

#[test]
fn reassembler_pusi_pointer_spans_whole_payload() {
    // A section spans into a PUSI packet whose pointer covers the ENTIRE
    // remaining payload (no new section starts here) — the tail must be
    // appended and the section completed once the count is satisfied.
    let spanning = test_fixtures::psi::short_section(0x42, &[0x33u8; 40]); // 43 bytes
    let head = 20;
    let payload_a = build_pusi_payload(0, &[], &spanning[..head]);
    let tail = &spanning[head..]; // 23 bytes — exactly the rest of payload B

    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload_a, true);
    // Packet B: pointer = 23 = all remaining bytes; no new section follows.
    reasm.feed(&build_pusi_payload_pointer_spanning_all(tail), true);

    let out = reasm.pop_section().expect("spanning section completes");
    assert_eq!(out.as_ref(), &spanning[..]);
    assert!(reasm.pop_section().is_none());
}

/// Build a PUSI payload whose `pointer_field` equals the whole tail (so the
/// pointer spans to the end of the payload and no new section starts).
fn build_pusi_payload_pointer_spanning_all(tail: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(1 + tail.len());
    v.push(tail.len() as u8);
    v.extend_from_slice(tail);
    v
}

#[test]
fn reassembler_discards_a_retransmitted_continuation_packet() {
    let mut section = vec![0x4Eu8, 0xB0, 0x00];
    section.resize(300, 0x5A);
    section[1] = 0xB0 | (((300 - 3) >> 8) as u8);
    section[2] = ((300 - 3) & 0xFF) as u8;
    let mut first = vec![0x00u8];
    first.extend_from_slice(&section[..183]);

    let mut reasm = SectionReassembler::default();
    reasm.feed_with_continuity(&first, true, cc(0), false);
    reasm.feed_with_continuity(&section[183..250], false, cc(1), false);
    reasm.feed_with_continuity(&section[183..250], false, cc(1), false);
    reasm.feed_with_continuity(&section[250..], false, cc(2), false);

    let out = reasm.pop_section().expect("section survives the duplicate");
    assert_eq!(out.as_ref(), &section[..]);
    assert!(reasm.pop_section().is_none());
}

#[test]
fn a_packet_after_a_discontinuity_with_an_unchanged_counter_is_not_a_duplicate() {
    let mut section = vec![0x4Eu8, 0xB0, 0x00];
    section.resize(300, 0x5A);
    section[1] = 0xB0 | (((300 - 3) >> 8) as u8);
    section[2] = ((300 - 3) & 0xFF) as u8;
    let mut first = vec![0x00u8];
    first.extend_from_slice(&section[..183]);

    let mut reasm = SectionReassembler::default();
    reasm.feed_with_continuity(&first, true, cc(0), false);
    reasm.feed_with_continuity(&section[183..250], false, cc(0), true);
    reasm.feed_with_continuity(&section[250..], false, cc(1), false);

    let out = reasm
        .pop_section()
        .expect("section survives the discontinuity");
    assert_eq!(out.as_ref(), &section[..]);
    assert!(reasm.pop_section().is_none());
}

#[test]
fn reassembler_completes_max_length_section_and_stays_usable() {
    // A section declaring the maximum `section_length` (0xFFF → 4098 bytes
    // total). The 12-bit length structurally caps the buffer at
    // MAX_SECTION_SIZE, so there is no unbounded growth — and (unlike the
    // pre-#148 guard, which discarded once buf+payload crossed the cap) a
    // valid max-length section completes at its declared length.
    let mut section = Vec::with_capacity(MAX_SECTION_SIZE);
    section.push(0x00); // table_id
    section.push(0xB0 | ((4095u16 >> 8) as u8 & 0x0F));
    section.push(0xFF); // section_length = 0xFFF
    section.resize(MAX_SECTION_SIZE, 0u8);
    assert_eq!(section.len(), MAX_SECTION_SIZE);

    let mut reasm = SectionReassembler::default();
    let mut first = vec![0x00u8]; // pointer_field 0
    first.extend_from_slice(&section[..183]);
    reasm.feed(&first, true);
    assert!(
        reasm.pop_section().is_none(),
        "incomplete until the declared length arrives"
    );

    for chunk in section[183..].chunks(184) {
        reasm.feed(chunk, false);
    }
    let out = reasm
        .pop_section()
        .expect("max-length section completes at its declared length");
    assert_eq!(out.len(), MAX_SECTION_SIZE);
    assert_eq!(out.as_ref(), &section[..]);
    assert!(reasm.is_empty());

    // Extra trailing continuation data after completion is ignored (the
    // buffer is empty, so a non-PUSI payload is dropped) — no panic, no
    // spurious section.
    reasm.feed(&[0u8; 184], false);
    assert!(reasm.pop_section().is_none());

    // State must be resettable — a fresh valid PUSI section works.
    let valid_section = test_fixtures::psi::short_section(0x00, &[0xAA]);
    let payload2 = build_pusi_payload(0, &[], &valid_section);
    reasm.feed(&payload2, true);
    let out = reasm
        .pop_section()
        .expect("fresh section should pop after reset");
    assert_eq!(out.as_ref(), &valid_section[..]);
}

#[test]
fn reassembler_handles_pusi_with_nonzero_pointer_field() {
    // payload = pointer_field=3, 3 bytes of prior-section tail, then new section.
    let prior_tail = vec![0x11, 0x22, 0x33];
    let new_section = test_fixtures::psi::short_section(0x02, &[0xBB]);
    assert_eq!(new_section.len(), 4);
    let payload = build_pusi_payload(3, &prior_tail, &new_section);

    let mut reasm = SectionReassembler::default();
    reasm.feed(&payload, true);

    let out = reasm
        .pop_section()
        .expect("section after pointer_field skip should pop");
    assert_eq!(out.as_ref(), &new_section[..]);
}

#[test]
fn reassembler_ignores_continuation_before_pusi() {
    // Feed a non-PUSI payload first (no prior PUSI seen).
    // SectionReassembler should discard it and stay empty.
    let pkt = make_packet(0x00, 0x00, PAYLOAD_FLAG, &[0xAA, 0xBB, 0xCC]);

    let mut reasm = SectionReassembler::default();
    reasm.feed(&pkt[4..], false); // no PUSI

    assert!(
        reasm.pop_section().is_none(),
        "no section should appear without prior PUSI"
    );
    assert!(
        reasm.pop_section().is_none(),
        "second pop should also be none"
    );
}

/// A PUSI packet with an empty payload (adaptation field ate the body)
/// is malformed but must not panic — it drops sync.
#[test]
fn reassembler_empty_pusi_payload_does_not_panic() {
    let mut reasm = SectionReassembler::default();
    reasm.feed(&[], true);
    assert!(reasm.pop_section().is_none());
    // Recovers on the next clean PUSI.
    let payload = vec![0x00u8, 0x72, 0x70, 0x01, 0x00];
    reasm.feed(&payload, true);
    assert!(reasm.pop_section().is_some());
}

/// A maximal short-form private section (section_length 0xFFF, total
/// 4098 bytes) reassembles — the ceiling is 12-bit length + 3-byte
/// header, not 4096.
#[test]
fn reassembler_accepts_maximal_private_section() {
    let mut section = vec![0x80u8, 0x7F, 0xFF]; // user-private tid, SSI=0, len 0xFFF
    section.resize(3 + 0xFFF, 0xAB);

    let mut reasm = SectionReassembler::default();
    // First TS payload: pointer_field 0 then the section start.
    let mut first = vec![0x00];
    first.extend_from_slice(&section[..183]);
    reasm.feed(&first, true);
    for chunk in section[183..].chunks(184) {
        reasm.feed(chunk, false);
    }
    let out = reasm.pop_section().expect("4098-byte section should pop");
    assert_eq!(out.len(), 4098);
    assert_eq!(out.as_ref(), &section[..]);
}

/// Issue #148: a near-maximal section whose final continuation packet
/// carries the section tail followed by `0xFF` **stuffing** must still
/// complete. The old overflow guard counted the trailing stuffing toward
/// `MAX_SECTION_SIZE` and dropped the section.
#[test]
fn reassembler_completes_large_section_with_trailing_stuffing() {
    let body = vec![0x5Au8; 4096 - 3];
    let section = test_fixtures::psi::short_section(0x50, &body); // 4096 bytes total
    assert_eq!(section.len(), 4096);

    let mut reasm = SectionReassembler::default();
    // First payload (PUSI): pointer_field 0 + first 183 section bytes.
    let mut first = vec![0x00u8];
    first.extend_from_slice(&section[..183]);
    reasm.feed(&first, true);

    // Continuation payloads of a full 184 bytes each; the final one is
    // padded with 0xFF stuffing to a complete 184-byte payload, exactly as
    // a real TS packet would carry it.
    let mut pos = 183usize;
    while pos < section.len() {
        let take = (section.len() - pos).min(184);
        let mut payload = section[pos..pos + take].to_vec();
        if take < 184 {
            payload.resize(184, 0xFF); // stuffing
        }
        reasm.feed(&payload, false);
        pos += take;
    }

    let out = reasm
        .pop_section()
        .expect("4096-byte section must complete despite trailing stuffing (#148)");
    assert_eq!(out.len(), 4096);
    assert_eq!(out.as_ref(), &section[..]);
    assert!(reasm.is_empty(), "stuffing tail must be discarded");
}

// ── adaptation field / PCR (ISO/IEC 13818-1 §2.4.3.4–2.4.3.5) ──

#[test]
fn pcr_as_27mhz_known_value() {
    assert_eq!(
        Pcr::from_parts(10_000, 0).expect("in range").as_27mhz(),
        3_000_000
    );
    // base*300 + extension: 1*300 + 100 = 400.
    assert_eq!(Pcr::from_parts(1, 100).expect("in range").as_27mhz(), 400);
}

#[test]
fn pcr_decode_from_bytes() {
    // 6-byte PCR encoding base=10000, extension=0 (reserved bits set).
    let af = [0x10u8, 0x00, 0x00, 0x13, 0x88, 0x7E, 0x00];
    let pcr = Pcr::parse(&af, 1).expect("6 bytes present");
    assert_eq!(pcr, Pcr::from_parts(10_000, 0).expect("in range"));
    assert_eq!((pcr.base(), pcr.extension()), (10_000, 0));
    assert_eq!(pcr.as_27mhz(), 3_000_000);
}

#[test]
fn adaptation_field_flags_and_pcr() {
    let mut raw = [0xAAu8; TS_PACKET_SIZE];
    raw[0] = TS_SYNC_BYTE;
    raw[1] = 0x01; // pid 0x0100
    raw[2] = 0x00;
    raw[3] = ADAPTATION_FLAG | PAYLOAD_FLAG;
    raw[4] = 7; // adaptation_field_length: 1 flags + 6 PCR
    raw[5] = AF_DISCONTINUITY | AF_PCR_FLAG;
    raw[6..12].copy_from_slice(&[0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]);
    // raw[12..] stays 0xAA = payload.

    let pkt = TsPacket::parse(&raw).expect("valid packet");
    let af = pkt
        .adaptation_field()
        .expect("has adaptation field")
        .expect("adaptation field parses");
    assert!(af.discontinuity_indicator);
    assert!(!af.random_access_indicator);
    assert_eq!(af.pcr, Some(Pcr::from_parts(10_000, 0).expect("in range")));
    assert_eq!(af.pcr.unwrap().as_27mhz(), 3_000_000);
    assert!(af.opcr.is_none());
    assert!(af.splice_countdown.is_none());
    // Payload begins right after the adaptation field (cursor 4+1+7=12).
    let payload = pkt.payload.expect("payload present");
    assert_eq!(payload.len(), TS_PACKET_SIZE - 12);
    assert_eq!(payload[0], 0xAA);
}

/// The one clock-reference locator agrees with the packet layout for both
/// PCR and OPCR, and never reports a field the adaptation field does not
/// actually reach. Pre-dedupe `ts_dup.rs` handled only PCR and `owned.rs`
/// walked flags with its own bit-walk; a shared locator must give both
/// callers the same answer for an OPCR that follows a PCR.
#[test]
fn clock_reference_slot_locates_pcr_then_opcr_and_rejects_unreached_fields() {
    let mut raw = [0xAAu8; TS_PACKET_SIZE];
    raw[0] = TS_SYNC_BYTE;
    raw[3] = ADAPTATION_FLAG | PAYLOAD_FLAG;
    raw[4] = (1 + 2 * PCR_FIELD_LEN) as u8; // flags + PCR + OPCR
    raw[5] = AF_PCR_FLAG | AF_OPCR_FLAG;

    // PCR occupies the first 6 bytes after the flags byte, OPCR the next.
    assert!(matches!(
        clock_reference_slot(&raw, AF_PCR_FLAG),
        ClockReferenceSlot::Field(r) if r == (CLOCK_REFERENCE_START..CLOCK_REFERENCE_START + PCR_FIELD_LEN)
    ));
    assert!(matches!(
        clock_reference_slot(&raw, AF_OPCR_FLAG),
        ClockReferenceSlot::Field(r) if r == (CLOCK_REFERENCE_START + PCR_FIELD_LEN..CLOCK_REFERENCE_START + 2 * PCR_FIELD_LEN)
    ));

    // A field-only adaptation field (af_len == 1 + 6) reaches PCR but not
    // OPCR: the OPCR flag claims a field the declared length cannot hold.
    raw[4] = (1 + PCR_FIELD_LEN) as u8;
    assert!(matches!(
        clock_reference_slot(&raw, AF_OPCR_FLAG),
        ClockReferenceSlot::TooShort { need, have }
            if need == 1 + 2 * PCR_FIELD_LEN && have == 1 + PCR_FIELD_LEN
    ));

    // No adaptation field at all.
    let payload_only = {
        let mut p = raw;
        p[3] = PAYLOAD_FLAG;
        p
    };
    assert!(matches!(
        clock_reference_slot(&payload_only, AF_PCR_FLAG),
        ClockReferenceSlot::NoAdaptationField
    ));

    // Flag clear on a packet with enough adaptation field to hold it.
    raw[4] = (1 + PCR_FIELD_LEN) as u8;
    raw[5] = AF_OPCR_FLAG;
    assert!(matches!(
        clock_reference_slot(&raw, AF_PCR_FLAG),
        ClockReferenceSlot::FlagClear
    ));

    // A slice truncated before the declared field ends reports the field
    // as unreachable, not a `Field` that runs past the buffer (the old
    // `ts_dup` copy checked `end > pkt.len()`; the locator must too).
    raw[5] = AF_PCR_FLAG;
    let truncated = &raw[..8];
    assert!(matches!(
        clock_reference_slot(truncated, AF_PCR_FLAG),
        ClockReferenceSlot::Truncated { need, have } if need == 12 && have == 8
    ));
}

#[test]
fn oversized_adaptation_field_length_is_rejected_not_truncated() {
    // W6 (#1074): `adaptation_field_length` (raw[4]) can only be 0..=183
    // (5 + af_len <= 188). 200 doesn't fit; pre-fix, `TsPacket::parse`
    // `.min()`-truncated the slice to whatever bytes remained instead of
    // rejecting it, disagreeing with `OwnedTsPacket::adaptation_field`
    // (which already returned `None` for the same bytes).
    let mut raw = [0xAAu8; TS_PACKET_SIZE];
    raw[0] = TS_SYNC_BYTE;
    raw[1] = 0x01;
    raw[2] = 0x00;
    raw[3] = ADAPTATION_FLAG; // no payload flag: has_payload = false
    raw[4] = 200; // adaptation_field_length: does not fit in 188 bytes

    let pkt = TsPacket::parse(&raw).expect("header + af_len byte still parse");
    assert!(
        pkt.adaptation_field().is_none(),
        "an over-long adaptation field must be rejected, not truncated"
    );
    assert!(pkt.payload.is_none());

    // Cross-check against the owned view, which already rejected this.
    let owned = crate::owned::OwnedTsPacket::parse(raw).unwrap();
    assert!(owned.adaptation_field().is_none());
}

#[test]
fn no_adaptation_returns_none() {
    let mut raw = [0x00u8; TS_PACKET_SIZE];
    raw[0] = TS_SYNC_BYTE;
    raw[1] = 0x01;
    raw[3] = PAYLOAD_FLAG; // payload only
    let pkt = TsPacket::parse(&raw).expect("valid");
    assert!(pkt.adaptation_field().is_none());
    assert!(pkt.adaptation.is_none());
}

#[test]
fn adaptation_field_splice_countdown_negative() {
    let mut raw = [0xAAu8; TS_PACKET_SIZE];
    raw[0] = TS_SYNC_BYTE;
    raw[1] = 0x01;
    raw[2] = 0x00;
    raw[3] = ADAPTATION_FLAG | PAYLOAD_FLAG;
    raw[4] = 2; // 1 flags + 1 splice_countdown
    raw[5] = AF_SPLICING_FLAG;
    raw[6] = 0xFB; // -5 as i8
    let pkt = TsPacket::parse(&raw).expect("valid");
    let af = pkt.adaptation_field().unwrap().unwrap();
    assert_eq!(af.splice_countdown, Some(-5));
    assert!(af.pcr.is_none());
}

// ── ScramblingControl / AdaptationFieldControl enums ──

#[test]
fn scrambling_control_all_values() {
    assert_eq!(
        ScramblingControl::from_bits(0b00),
        ScramblingControl::NotScrambled
    );
    assert_eq!(
        ScramblingControl::from_bits(0b01),
        ScramblingControl::Reserved
    );
    assert_eq!(
        ScramblingControl::from_bits(0b10),
        ScramblingControl::EvenKey
    );
    assert_eq!(
        ScramblingControl::from_bits(0b11),
        ScramblingControl::OddKey
    );
    // name() labels
    assert_eq!(ScramblingControl::NotScrambled.name(), "not_scrambled");
    assert_eq!(ScramblingControl::Reserved.name(), "reserved");
    assert_eq!(ScramblingControl::EvenKey.name(), "even_key");
    assert_eq!(ScramblingControl::OddKey.name(), "odd_key");
    // Display delegates to name()
    assert_eq!(ScramblingControl::NotScrambled.to_string(), "not_scrambled");
    assert_eq!(ScramblingControl::OddKey.to_string(), "odd_key");
    // Masking: only low 2 bits matter
    assert_eq!(
        ScramblingControl::from_bits(0xFF),
        ScramblingControl::OddKey
    );
}

#[test]
fn adaptation_field_control_all_values() {
    assert_eq!(
        AdaptationFieldControl::from_flags(false, false),
        AdaptationFieldControl::Reserved
    );
    assert_eq!(
        AdaptationFieldControl::from_flags(false, true),
        AdaptationFieldControl::PayloadOnly
    );
    assert_eq!(
        AdaptationFieldControl::from_flags(true, false),
        AdaptationFieldControl::AdaptationOnly
    );
    assert_eq!(
        AdaptationFieldControl::from_flags(true, true),
        AdaptationFieldControl::AdaptationAndPayload
    );
    // name()
    assert_eq!(AdaptationFieldControl::Reserved.name(), "reserved");
    assert_eq!(AdaptationFieldControl::PayloadOnly.name(), "payload_only");
    assert_eq!(
        AdaptationFieldControl::AdaptationOnly.name(),
        "adaptation_only"
    );
    assert_eq!(
        AdaptationFieldControl::AdaptationAndPayload.name(),
        "adaptation_and_payload"
    );
    // Display
    assert_eq!(
        AdaptationFieldControl::PayloadOnly.to_string(),
        "payload_only"
    );
}

#[test]
fn ts_header_field_types_carry_the_decoded_values() {
    let hdr = TsHeader {
        tei: false,
        pusi: false,
        pid: Pid::from_const(0x0100),
        scrambling: ScramblingControl::EvenKey,
        adaptation_field_control: AdaptationFieldControl::PayloadOnly,
        continuity_counter: ContinuityCounter::ZERO,
    };
    assert_eq!(hdr.scrambling, ScramblingControl::EvenKey);
    assert_eq!(
        hdr.adaptation_field_control,
        AdaptationFieldControl::PayloadOnly
    );
    assert!(hdr.has_payload());
    assert!(!hdr.has_adaptation());

    let hdr_both = TsHeader {
        adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
        ..hdr
    };
    assert_eq!(
        hdr_both.adaptation_field_control,
        AdaptationFieldControl::AdaptationAndPayload
    );
    assert!(hdr_both.has_adaptation() && hdr_both.has_payload());
}

#[test]
fn reserved_adaptation_field_control_is_preserved_through_parse_and_serialize() {
    // `00` is already a named variant; a header carrying it round-trips
    // instead of collapsing into a pair of false flags.
    let bytes = [TS_SYNC_BYTE, 0x00, 0x00, 0x05];
    let hdr = TsHeader::parse(&bytes).expect("parse");
    assert_eq!(
        hdr.adaptation_field_control,
        AdaptationFieldControl::Reserved
    );
    assert!(!hdr.has_adaptation() && !hdr.has_payload());
    let mut out = [0u8; 4];
    hdr.serialize_into(&mut out).expect("serialize");
    assert_eq!(out, bytes);
}

// ── iter_packets / extract_ts_payload helpers ──

#[test]
fn iter_packets_yields_valid_and_skips_bad_sync() {
    // Two valid packets back-to-back, then one bad-sync packet.
    let pkt1 = make_packet(0x00, 0x00, PAYLOAD_FLAG, &[0xAA; 10]);
    let pkt2 = make_packet(0x40, 0x64, PAYLOAD_FLAG, &[0xBB; 10]);
    let mut bad = [0u8; TS_PACKET_SIZE];
    bad[0] = 0x00; // bad sync byte

    let mut buf = Vec::new();
    buf.extend_from_slice(&pkt1);
    buf.extend_from_slice(&pkt2);
    buf.extend_from_slice(&bad);

    let pkts: Vec<_> = super::iter_packets(&buf).collect();
    assert_eq!(pkts.len(), 2, "bad sync packet must be skipped");
    assert_eq!(pkts[0].header.pid, Pid::from_const(0x0000));
    assert_eq!(pkts[1].header.pid, Pid::from_const(0x0064));
}

#[test]
fn extract_ts_payload_payload_only() {
    let pkt = make_packet(0x00, 0x00, PAYLOAD_FLAG, &[0xABu8; 10]);
    let p = super::extract_ts_payload(&pkt).expect("payload present");
    assert_eq!(p[0], 0xAB);
    assert_eq!(p.len(), TS_PACKET_SIZE - 4);
}

#[test]
fn extract_ts_payload_adaptation_only_returns_none() {
    let pkt = make_packet(0x00, 0x00, ADAPTATION_FLAG, &[]);
    assert!(super::extract_ts_payload(&pkt).is_none());
}

// ── Pcr write-side ──────────────────────────────────────────────────────

/// `from_27mhz(v).as_27mhz() == v` for representative values
/// (ISO/IEC 13818-1:2007 §2.4.3.5).
#[test]
fn pcr_from_27mhz_round_trips() {
    for &ticks in &[0u64, 1, 300, 27_000_000, u64::from(u32::MAX), 8_589_934_591] {
        let pcr = Pcr::from_27mhz(ticks).expect("in range");
        assert_eq!(pcr.as_27mhz(), ticks, "ticks={ticks}");
    }
}

/// `to_field_bytes` → `parse` → same `Pcr` (field-bytes round-trip).
///
/// The extension cases stop at 299: the 9-bit wire field can carry
/// `300..=511`, but those cannot name a 27 MHz position, and
/// `pcr_wire_extension_at_or_above_300_is_rejected` pins that.
#[test]
fn pcr_to_field_bytes_round_trips_parse() {
    let cases = [
        Pcr::from_parts(0, 0).expect("in range"),
        Pcr::from_parts(10_000, 0).expect("in range"),
        Pcr::from_parts(1, 100).expect("in range"),
        Pcr::from_parts(0x1_FFFF_FFFF, 299).expect("in range"),
    ];
    for pcr in cases {
        let bytes = pcr.to_field_bytes();
        // Prefix the 6 bytes with a dummy flags byte so the offset is 1,
        // matching the parse() calling convention inside AdaptationField::parse.
        let mut af = [0u8; 7];
        af[1..7].copy_from_slice(&bytes);
        let decoded = Pcr::parse(&af, 1).expect("parse round-trip");
        assert_eq!(decoded, pcr, "round-trip failed for {pcr:?}");
    }
}

/// A full-width PCR survives the wire codec byte-exactly.
#[test]
fn pcr_full_width_extension_round_trips_the_field() {
    let pcr = Pcr::from_parts(0x1_FFFF_FFFF, 299).expect("in range");
    // byte 4: base[0] = 1 (bit 7), reserved 6 bits (0x7E), ext[8] = 1 (bit 0).
    assert_eq!(pcr.to_field_bytes(), [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x2B]);
    assert_eq!(Pcr::parse(&pcr.to_field_bytes(), 0).expect("parse"), pcr);
    assert_eq!(
        pcr.as_27mhz(),
        broadcast_common::clock33::PCR_WRAP_27MHZ - 1
    );
}

/// The 9-bit wire extension can encode 300..=511, which is off the 27 MHz
/// clock. Parsing keeps it (lossless round trip) and the checked view
/// reports it, so a real capture still parses and re-serializes.
#[test]
fn pcr_off_clock_wire_extension_parses_losslessly_and_reports() {
    let mut bytes = Pcr::from_parts(5, 0).expect("in range").to_field_bytes();
    bytes[4] |= 0x01; // extension bit 8
    bytes[5] = 0x2C; // extension = 0x12C = 300
    let pcr = Pcr::parse(&bytes, 0).expect("a wire-legal field parses");
    assert_eq!((pcr.base(), pcr.extension()), (5, 300));
    assert_eq!(
        pcr.to_field_bytes(),
        bytes,
        "re-serializes byte-identically"
    );
    assert!(!pcr.clock().is_valid());
    assert!(matches!(
        pcr.to_clock27(),
        Err(Error::ClockOutOfRange(
            broadcast_common::clock33::ClockOutOfRange {
                field: "27 MHz extension",
                value: 300,
                ..
            }
        ))
    ));
    // Every extension the 9-bit field can carry survives the codec.
    for ext in 0u16..512 {
        let mut bytes = Pcr::from_parts(0x1_2345_6789 & ((1 << 33) - 1), 0)
            .expect("in range")
            .to_field_bytes();
        bytes[4] = (bytes[4] & !0x01) | ((ext >> 8) as u8 & 0x01);
        bytes[5] = (ext & 0xFF) as u8;
        let decoded = Pcr::parse(&bytes, 0).expect("extension is 9 bits on the wire");
        assert_eq!(decoded.extension(), ext);
        assert_eq!(decoded.to_field_bytes(), bytes);
        assert_eq!(decoded.to_clock27().is_ok(), ext < 300);
    }
}

/// Known vector from ts.rs existing test — base=10000, extension=0 produces
/// the 6-byte encoding `[0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]`.
#[test]
fn pcr_to_field_bytes_known_vector() {
    let pcr = Pcr::from_parts(10_000, 0).expect("in range");
    let bytes = pcr.to_field_bytes();
    assert_eq!(bytes, [0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]);
}

// ── ScramblingControl to_bits ───────────────────────────────────────────

#[test]
fn scrambling_control_to_bits_inverse_of_from_bits() {
    for bits in 0u8..=3 {
        let sc = ScramblingControl::from_bits(bits);
        assert_eq!(sc.to_bits(), bits, "to_bits() != from_bits() for {bits}");
    }
}

// ── AdaptationFieldControl to_bits / to_flags ──────────────────────────

#[test]
fn adaptation_field_control_to_bits_inverse_of_from_flags() {
    let cases = [
        (false, false, 0b00u8),
        (false, true, 0b01),
        (true, false, 0b10),
        (true, true, 0b11),
    ];
    for (has_af, has_pl, expected_bits) in cases {
        let afc = AdaptationFieldControl::from_flags(has_af, has_pl);
        assert_eq!(afc.to_bits(), expected_bits);
        assert_eq!(afc.to_flags(), (has_af, has_pl));
    }
}

// ── AdaptationField serialize_into ─────────────────────────────────────

/// Build an adaptation field with PCR, serialize → parse → verify equal.
#[test]
fn adaptation_field_serialize_round_trip_with_pcr() {
    let original = AdaptationField {
        discontinuity_indicator: true,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: Some(Pcr::from_parts(10_000, 0).expect("in range")),
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: None,
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let len = original.serialized_len();
    assert_eq!(len, 7); // 1 flags + 6 PCR
    let mut buf = vec![0u8; len];
    let written = original.serialize_into(&mut buf).expect("serialize");
    assert_eq!(written, len);
    let decoded = AdaptationField::parse(&buf).expect("parse round-trip");
    assert_eq!(decoded, original);
}

/// W10 (#1129): `transport_private_data_length` is an 8-bit field but
/// used to be written with `tpd.len() as u8`, wrapping to a short length
/// while the full data was still copied after it.
#[test]
fn transport_private_data_over_255_bytes_rejected_not_wrapped() {
    let data = vec![0u8; 256];
    let af = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: None,
        opcr: None,
        splice_countdown: None,
        transport_private_data: Some(&data),
        extension: None,
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let mut buf = vec![0u8; af.serialized_len()];
    assert!(matches!(
        &(af.serialize_into(&mut buf)),
        Err(crate::error::Error::FieldOverflow(_))
    ));
}

/// Known-bytes test: flags=0x30 (discontinuity + PCR), known PCR vector.
#[test]
fn adaptation_field_serialize_produces_known_bytes() {
    // Matches the packet in ts.rs `adaptation_field_flags_and_pcr` test:
    // raw[5] = AF_DISCONTINUITY | AF_PCR_FLAG = 0x90
    // raw[6..12] = [0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]
    let af = AdaptationField {
        discontinuity_indicator: true,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: Some(Pcr::from_parts(10_000, 0).expect("in range")),
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: None,
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let mut buf = [0u8; 7];
    af.serialize_into(&mut buf).unwrap();
    assert_eq!(buf[0], AF_DISCONTINUITY | AF_PCR_FLAG);
    assert_eq!(&buf[1..7], &[0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]);
}

/// Serialize → parse round-trip for AdaptationField with OPCR + splice_countdown.
#[test]
fn adaptation_field_serialize_round_trip_opcr_and_splice() {
    let original = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: true,
        elementary_stream_priority_indicator: true,
        pcr: Some(Pcr::from_parts(1, 100).expect("in range")),
        opcr: Some(Pcr::from_parts(999, 5).expect("in range")),
        splice_countdown: Some(-3),
        transport_private_data: None,
        extension: None,
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let len = original.serialized_len();
    assert_eq!(len, 1 + 6 + 6 + 1); // flags + PCR + OPCR + splice
    let mut buf = vec![0u8; len];
    original.serialize_into(&mut buf).unwrap();
    let decoded = AdaptationField::parse(&buf).expect("parse");
    assert_eq!(decoded, original);
}

/// Flags-only AdaptationField (no PCR/OPCR/splice).
#[test]
fn adaptation_field_serialize_flags_only() {
    let af = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: true,
        elementary_stream_priority_indicator: false,
        pcr: None,
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: None,
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    assert_eq!(af.serialized_len(), 1);
    let mut buf = [0u8; 1];
    af.serialize_into(&mut buf).unwrap();
    assert_eq!(buf[0], AF_RANDOM_ACCESS);
    let decoded = AdaptationField::parse(&buf).unwrap();
    assert_eq!(decoded, af);
}

/// OutputBufferTooSmall returned when buffer is too short.
#[test]
fn adaptation_field_serialize_rejects_small_buffer() {
    let af = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: Some(Pcr::from_parts(0, 0).expect("in range")),
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: None,
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let mut buf = [0u8; 3]; // need 7
    assert!(matches!(
        af.serialize_into(&mut buf),
        Err(Error::OutputBufferTooSmall(..))
    ));
}

// ── AdaptationFieldExtension (§2.4.3.5) ────────────────────────────────

/// Round-trip LTW field.
#[test]
fn adaptation_field_extension_ltw_round_trip() {
    let ext = AdaptationFieldExtension {
        ltw: Some(Ltw {
            ltw_valid_flag: true,
            ltw_offset: LtwOffset::new(0x1234).expect("in range"),
        }),
        piecewise_rate: None,
        seamless_splice: None,
        ..AdaptationFieldExtension::new()
    };
    let mut buf = vec![0u8; ext.serialized_len()];
    ext.serialize_into(&mut buf).unwrap();
    // Parse via AdaptationField (extension is the last field)
    // Build a full AdaptationField with only the extension set.
    let af = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: None,
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: Some(ext),
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let len = af.serialized_len();
    let mut abuf = vec![0u8; len];
    af.serialize_into(&mut abuf).unwrap();
    let decoded = AdaptationField::parse(&abuf).unwrap();
    assert_eq!(decoded.extension, Some(ext));
}

/// Round-trip piecewise_rate field.
#[test]
fn adaptation_field_extension_piecewise_rate_round_trip() {
    let af = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: None,
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: Some(AdaptationFieldExtension {
            ltw: None,
            piecewise_rate: Some(PiecewiseRate::MAX),
            seamless_splice: None,
            ..AdaptationFieldExtension::new()
        }),
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let mut buf = vec![0u8; af.serialized_len()];
    af.serialize_into(&mut buf).unwrap();
    let decoded = AdaptationField::parse(&buf).unwrap();
    assert_eq!(
        decoded.extension.unwrap().piecewise_rate,
        Some(PiecewiseRate::MAX)
    );
}

/// Round-trip seamless_splice field.
#[test]
fn adaptation_field_extension_seamless_splice_round_trip() {
    let af = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: None,
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: Some(AdaptationFieldExtension {
            ltw: None,
            piecewise_rate: None,
            seamless_splice: Some(SeamlessSplice::new(0xA, 0x1_2345_6789)),
            ..AdaptationFieldExtension::new()
        }),
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let mut buf = vec![0u8; af.serialized_len()];
    af.serialize_into(&mut buf).unwrap();
    let decoded = AdaptationField::parse(&buf).unwrap();
    let ss = decoded.extension.unwrap().seamless_splice.unwrap();
    assert_eq!(ss.splice_type, 0xA);
    assert_eq!(ss.dts_next_au, 0x1_2345_6789);
}

/// A `DTS_next_AU` wider than 33 bits or a `splice_type` wider than the
/// nibble used to be reduced modulo the field width and written as a
/// different, valid-looking value.
#[test]
fn adaptation_field_extension_seamless_splice_rejects_over_range_fields() {
    let mut ss = SeamlessSplice::new(0xA, 0x1_2345_6789);
    ss.dts_next_au = 1 << SeamlessSplice::DTS_NEXT_AU_BITS;
    assert!(matches!(ss.to_marked_field(), Err(Error::FieldOverflow(_))));
    ss.dts_next_au = (1 << SeamlessSplice::DTS_NEXT_AU_BITS) - 1;
    assert!(ss.to_marked_field().is_ok());

    let mut ss = SeamlessSplice::new(0x10, 0x1_2345_6789);
    assert!(matches!(ss.to_marked_field(), Err(Error::FieldOverflow(_))));
    ss.splice_type = 0x0F;
    ss.marker_bits = SPLICE_MARKERS_VALUE + 1;
    assert!(matches!(ss.to_marked_field(), Err(Error::FieldOverflow(_))));
    ss.marker_bits = SPLICE_MARKERS_VALUE;
    assert!(ss.to_marked_field().is_ok());
}

/// `ltw_offset` and `piecewise_rate` used to be written with their wire
/// masks, so an over-range value became a different valid value; the
/// bounded newtypes refuse it at construction and the serializer rechecks.
#[test]
fn adaptation_field_extension_rejects_over_range_ltw_and_rate() {
    assert!(matches!(
        LtwOffset::new(0x8000),
        Err(Error::FieldOverflow(_))
    ));
    assert_eq!(LtwOffset::new(LtwOffset::MAX.get()), Ok(LtwOffset::MAX));
    assert!(matches!(
        PiecewiseRate::new(0x40_0000),
        Err(Error::FieldOverflow(_))
    ));
    assert_eq!(PiecewiseRate::new(0x3F_FFFF), Ok(PiecewiseRate::MAX));

    let mut ext = AdaptationFieldExtension::new();
    ext.ltw = Some(Ltw {
        ltw_valid_flag: true,
        ltw_offset: LtwOffset::MAX,
    });
    ext.piecewise_rate = Some(PiecewiseRate::MAX);
    let mut buf = vec![0u8; ext.serialized_len()];
    ext.serialize_into(&mut buf).unwrap();
    assert_eq!(buf[1..3], [0xDF, 0xFF]);
    assert_eq!(buf[3..6], [0xFF, 0xFF, 0xFF]);
    assert_eq!(AdaptationFieldExtension::parse(&buf).unwrap(), ext);
}

/// An over-range `pcr_reserved` used to be shifted into the PCR base bits
/// (writing a different clock value) instead of being rejected.
#[test]
fn adaptation_field_serialize_rejects_over_range_reserved_bits() {
    let mut af = AdaptationField::new();
    af.pcr = Some(Pcr::from_parts(0, 0).expect("in range"));
    let mut ok = [0u8; 7];
    af.serialize_into(&mut ok).unwrap();
    assert_eq!(&ok[1..6], &[0x00, 0x00, 0x00, 0x00, 0x7E]);

    af.pcr_reserved = PCR_RESERVED_VALUE + 1;
    let mut buf = [0u8; 7];
    assert!(matches!(
        af.serialize_into(&mut buf),
        Err(Error::FieldOverflow(_))
    ));
}

/// Round-trip with transport_private_data.
#[test]
fn adaptation_field_transport_private_data_round_trip() {
    let tpd = [0xDE, 0xAD, 0xBE, 0xEF];
    let af = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: None,
        opcr: None,
        splice_countdown: None,
        transport_private_data: Some(&tpd),
        extension: None,
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let mut buf = vec![0u8; af.serialized_len()];
    af.serialize_into(&mut buf).unwrap();
    let decoded = AdaptationField::parse(&buf).unwrap();
    assert_eq!(decoded.transport_private_data, Some(tpd.as_slice()));
}

/// PCR + `0xFF` stuffing round-trips byte-identical, and the stuffing is
/// re-emitted as `0xFF` (ISO/IEC 13818-1:2007 §2.4.3.4).
#[test]
fn adaptation_field_stuffing_round_trip() {
    let af = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: Some(Pcr::from_parts(12_345, 7).expect("in range")),
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: None,
        stuffing: &[0xFF; 20],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    // 1 flags + 6 PCR + 20 stuffing.
    assert_eq!(af.serialized_len(), 27);
    let mut buf = vec![0u8; af.serialized_len()];
    af.serialize_into(&mut buf).unwrap();
    // Trailing bytes are 0xFF stuffing.
    assert!(buf[7..27].iter().all(|&b| b == 0xFF));
    let decoded = AdaptationField::parse(&buf).unwrap();
    assert_eq!(decoded.stuffing.len(), 20);
    assert_eq!(decoded, af);
    // Pure stuffing (flags-only body padded out) also round-trips.
    let pure = AdaptationField {
        discontinuity_indicator: false,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: None,
        opcr: None,
        splice_countdown: None,
        transport_private_data: None,
        extension: None,
        stuffing: &[0xFF; 5],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let mut pbuf = vec![0u8; pure.serialized_len()];
    pure.serialize_into(&mut pbuf).unwrap();
    assert_eq!(pbuf, vec![0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    assert_eq!(AdaptationField::parse(&pbuf).unwrap(), pure);
}

/// All optional fields together: PCR + splice + TPD + extension.
#[test]
fn adaptation_field_all_fields_round_trip() {
    let tpd = [0x01u8, 0x02, 0x03];
    let af = AdaptationField {
        discontinuity_indicator: true,
        random_access_indicator: false,
        elementary_stream_priority_indicator: false,
        pcr: Some(Pcr::from_parts(90_000, 50).expect("in range")),
        opcr: None,
        splice_countdown: Some(10),
        transport_private_data: Some(&tpd),
        extension: Some(AdaptationFieldExtension {
            ltw: Some(Ltw {
                ltw_valid_flag: false,
                ltw_offset: LtwOffset::new(500).expect("in range"),
            }),
            piecewise_rate: Some(PiecewiseRate::new(12345).expect("in range")),
            seamless_splice: None,
            ..AdaptationFieldExtension::new()
        }),
        stuffing: &[],
        pcr_reserved: PCR_RESERVED_VALUE,
        opcr_reserved: PCR_RESERVED_VALUE,
    };
    let len = af.serialized_len();
    let mut buf = vec![0u8; len];
    af.serialize_into(&mut buf).unwrap();
    let decoded = AdaptationField::parse(&buf).unwrap();
    assert_eq!(decoded.pcr, af.pcr);
    assert_eq!(decoded.splice_countdown, af.splice_countdown);
    assert_eq!(decoded.transport_private_data, af.transport_private_data);
    assert_eq!(decoded.extension, af.extension);
    assert!(decoded.discontinuity_indicator);
}

/// Full round-trip: build a packet with PCR in adaptation field, parse
/// it, re-serialize the adaptation field, re-parse, assert PCR matches.
#[test]
fn adaptation_field_serialize_from_real_packet_bytes() {
    // Replicate the raw packet from `adaptation_field_flags_and_pcr`.
    let mut raw = [0xAAu8; TS_PACKET_SIZE];
    raw[0] = TS_SYNC_BYTE;
    raw[1] = 0x01;
    raw[2] = 0x00;
    raw[3] = ADAPTATION_FLAG | PAYLOAD_FLAG;
    raw[4] = 7;
    raw[5] = AF_DISCONTINUITY | AF_PCR_FLAG;
    raw[6..12].copy_from_slice(&[0x00, 0x00, 0x13, 0x88, 0x7E, 0x00]);

    let pkt = TsPacket::parse(&raw).unwrap();
    let af = pkt.adaptation_field().unwrap().unwrap();

    // Re-serialize.
    let mut ser = vec![0u8; af.serialized_len()];
    af.serialize_into(&mut ser).unwrap();
    let decoded = AdaptationField::parse(&ser).unwrap();
    assert_eq!(
        decoded.pcr,
        Some(Pcr::from_parts(10_000, 0).expect("in range"))
    );
    assert!(decoded.discontinuity_indicator);
}
