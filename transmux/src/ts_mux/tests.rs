use super::*;

#[test]
fn bounded_damage_helpers_share_the_same_location_shape() {
    let track = TrackId::new(7);
    let gap = super::pcr_gap_damage(track, 3);
    let clamped = super::clamped_damage(track, 5);
    assert_eq!(gap.kind(), DamageKind::LimitReached);
    assert_eq!(clamped.kind(), DamageKind::TimelineRepaired);
    assert_eq!(gap.severity(), Severity::Degraded);
    assert_eq!(clamped.severity(), Severity::Degraded);
    assert!(format!("{gap:?}").contains("track"));
    assert!(format!("{clamped:?}").contains("track"));
}

#[test]
fn psi_sections_keep_their_wire_header_shape() {
    let pat = super::psi::build_pat_section(Pid::from_const(0x1000)).unwrap();
    assert_eq!(
        pat,
        [
            0, 0xB0, 0x0D, 0, 1, 0xC1, 0, 0, 0, 1, 0xF0, 0, 42, 0xB1, 4, 0xB2
        ]
    );

    let pmt = super::psi::build_pmt_section(Pid::from_const(0x0100), &[], 3).unwrap();
    assert!(pmt.len() > 12);
    assert_eq!(pmt[0], 0x02);
    assert_eq!(pmt[5] & 0x1F, 0x07);
}

#[test]
#[cfg(feature = "hls")]
fn psi_pair_advances_each_continuity_counter_by_one() {
    let mut out = Vec::new();
    let (mut pat_cc, mut pmt_cc) = (3u8, 7u8);
    super::plan::emit_psi_pair(&mut out, &[0u8; 8], &[1u8; 8], &mut pat_cc, &mut pmt_cc);
    assert_eq!(out.len(), TS_PACKET_SIZE * 2);
    assert_eq!(out[3] & CC_MASK, 3);
    assert_eq!(out[TS_PACKET_SIZE + 3] & CC_MASK, 7);
    assert_eq!((pat_cc, pmt_cc), (4, 8));
}

#[test]
fn es_kind_stream_types_mirror_demux() {
    assert_eq!(EsKind::Avc.stream_type(), 0x1B);
    assert_eq!(EsKind::Hevc.stream_type(), 0x24);
    assert_eq!(EsKind::Mpeg2Video.stream_type(), 0x02);
    assert_eq!(EsKind::Aac.stream_type(), 0x0F);
    assert_eq!(
        EsKind::MpegAudio { is_mpeg2: false }.stream_type(),
        0x03,
        "MPEG-1 audio"
    );
    assert_eq!(
        EsKind::MpegAudio { is_mpeg2: true }.stream_type(),
        0x04,
        "MPEG-2 audio"
    );
    assert_eq!(EsKind::Ac3.stream_type(), 0x81);
    assert_eq!(EsKind::Eac3.stream_type(), 0x87);
    assert_eq!(EsKind::Dts.stream_type(), 0x82);
    assert_eq!(EsKind::MpegH.stream_type(), 0x2D);
    assert!(EsKind::Avc.is_video());
    assert!(EsKind::Hevc.is_video());
    assert!(EsKind::Mpeg2Video.is_video());
    assert!(!EsKind::Aac.is_video());
    assert!(!EsKind::MpegAudio { is_mpeg2: false }.is_video());
    // Opaque Data (issue #576): the preserved stream_type round-trips
    // verbatim regardless of carriage.
    assert_eq!(
        EsKind::Data {
            stream_type: 0x06,
            carriage: DataCarriage::Pes,
        }
        .stream_type(),
        0x06
    );
    assert_eq!(
        EsKind::Data {
            stream_type: 0x86,
            carriage: DataCarriage::Sections,
        }
        .stream_type(),
        0x86
    );
    assert!(
        EsKind::Data {
            stream_type: 0x86,
            carriage: DataCarriage::Sections,
        }
        .is_section_carried()
    );
    assert!(
        !EsKind::Data {
            stream_type: 0x06,
            carriage: DataCarriage::Pes,
        }
        .is_section_carried()
    );
}

#[test]
fn pat_section_crc_is_valid() {
    let pat = build_pat_section(PMT_PID).unwrap();
    // CRC over the whole section (incl. its own trailing CRC) must be 0 for a
    // valid MPEG-2 section (crc32_mpeg2 residue property).
    assert_eq!(crc32_mpeg2::compute(&pat), 0);
    assert_eq!(pat[0], TABLE_ID_PAT);
}

#[test]
fn pmt_version_wraps_modulo_32_across_changes() {
    let mut c = TsContinuity::new();
    let key = |n: u8| vec![n];
    assert_eq!(c.pmt_version_for(key(0)), 0, "first PMT is version 0");
    assert_eq!(c.pmt_version_for(key(0)), 0, "unchanged content keeps it");
    for n in 1..=SECTION_VERSION_MODULUS {
        assert_eq!(
            c.pmt_version_for(key(n)),
            n % SECTION_VERSION_MODULUS,
            "change {n}"
        );
    }
    assert_eq!(c.pmt_version_for(key(SECTION_VERSION_MODULUS)), 0);
}

#[test]
fn pmt_section_crc_is_valid() {
    let plans = alloc::vec![EsPlan {
        pid: ES_PID_BASE,
        stream_id: StreamId::new(STREAM_ID_VIDEO_BASE),
        kind: EsKind::Avc,
        asc: None,
        avc_sps_pps: Vec::new(),
        hevc_vps_sps_pps: Vec::new(),
        vvc_param_sets: Vec::new(),
        descriptors: Vec::new(),
    }];
    let pmt = build_pmt_section(ES_PID_BASE, &plans, 0).unwrap();
    assert_eq!(crc32_mpeg2::compute(&pmt), 0);
    assert_eq!(pmt[0], TABLE_ID_PMT);
}

#[test]
fn pmt_section_carries_es_info_descriptors() {
    // A Data ES's preserved descriptors must appear verbatim in the
    // PMT's ES_info loop (issue #576), and the CRC must still be valid.
    let descriptors = alloc::vec![0x59, 0x02, 0xAA, 0xBB]; // fake tag+len+body
    let plans = alloc::vec![EsPlan {
        pid: ES_PID_BASE,
        stream_id: StreamId::new(0),
        kind: EsKind::Data {
            stream_type: 0x06,
            carriage: DataCarriage::Pes,
        },
        asc: None,
        avc_sps_pps: Vec::new(),
        hevc_vps_sps_pps: Vec::new(),
        vvc_param_sets: Vec::new(),
        descriptors: descriptors.clone(),
    }];
    let pmt = build_pmt_section(ES_PID_BASE, &plans, 0).unwrap();
    assert_eq!(crc32_mpeg2::compute(&pmt), 0);
    // Locate the ES_info bytes: body starts at offset 8 (section header),
    // program_info_length is 0, so the ES loop starts right after the
    // 4-byte PCR_PID + program_info_length prefix.
    let es_loop_start = 8 + 4;
    assert_eq!(pmt[es_loop_start], 0x06, "stream_type");
    let es_info_length =
        (((pmt[es_loop_start + 3] & 0x0F) as usize) << 8) | pmt[es_loop_start + 4] as usize;
    assert_eq!(es_info_length, descriptors.len());
    let desc_start = es_loop_start + 5;
    assert_eq!(
        &pmt[desc_start..desc_start + es_info_length],
        &descriptors[..]
    );
}

#[test]
fn section_packets_are_whole_and_pusi() {
    let pat = build_pat_section(PMT_PID).unwrap();
    let pkts = packetise_section(PAT_PID, &pat, 0);
    assert_eq!(pkts.len(), 1);
    // sync byte + PUSI bit.
    assert_eq!(pkts[0][0], 0x47);
    assert_ne!(pkts[0][1] & 0x40, 0, "PUSI must be set on the first packet");
}

/// The 184-byte PSI payload (§2.4.4.2) minus the PUSI packet's
/// `pointer_field`: a section of exactly this many bytes fills one packet.
const ONE_PACKET_SECTION: usize = 183;

/// A section of `len` bytes whose every byte is its own index, so a
/// mis-split shows up as a moved byte rather than as a same-value overwrite.
fn numbered_section(len: usize) -> alloc::vec::Vec<u8> {
    (0..len).map(|i| i as u8).collect()
}

#[cfg(feature = "hls")]
#[test]
fn pcr_only_packets_repeat_the_counter_of_the_pcr_pid_not_another_pid() {
    const PCR_PID_CC: u8 = 5;
    const OTHER_PID_CC: u8 = 9;
    const GAP_START: u64 = 0;
    const GAP_END: u64 = 2 * MAX_PCR_INTERVAL_TICKS + 1;
    let pcr_pid = Pid::from_const(0x0101);
    let other_pid = Pid::from_const(0x0102);
    let payload_packet = |pid: Pid, cc: u8| {
        let mut pkt = [STUFFING_BYTE; TS_PACKET_SIZE];
        TsHeader {
            tei: false,
            pusi: false,
            pid,
            scrambling: ScramblingControl::NotScrambled,
            adaptation_field_control: AdaptationFieldControl::PayloadOnly,
            continuity_counter: ContinuityCounter::from_wire_masked(cc),
        }
        .serialize_into(&mut pkt[..TS_HEADER_LEN])
        .expect("4-byte TS header");
        pkt
    };
    let mut tagged = alloc::vec![
        TaggedPacket {
            order: GAP_START,
            track_index: 0,
            packet: payload_packet(pcr_pid, PCR_PID_CC),
            psi: false,
        },
        TaggedPacket {
            order: GAP_START,
            track_index: 1,
            packet: payload_packet(other_pid, OTHER_PID_CC),
            psi: false,
        },
    ];
    emit_pcr_only_packets(pcr_pid, &mut [GAP_START, GAP_END], u64::MAX, &mut tagged);
    let inserted: Vec<_> = tagged.iter().filter(|t| t.track_index == TIELESS).collect();
    assert_eq!(inserted.len(), 2, "two PCR-only packets fill the gap");
    for t in inserted {
        assert_eq!(t.packet[CC_OFFSET] & CC_MASK, PCR_PID_CC);
    }
}

#[test]
fn packetise_section_fits_183_bytes_in_one_packet() {
    let section = numbered_section(ONE_PACKET_SECTION);
    let pkts = packetise_section(PAT_PID, &section, 0);
    assert_eq!(pkts.len(), 1, "183 section bytes + pointer_field = 184");
    assert_eq!(pkts[0][4], 0, "pointer_field is 0");
    assert_eq!(&pkts[0][5..], &section[..], "the section follows whole");
    assert_eq!(pkts[0][3] & 0x0F, 0, "first packet carries CC 0");
}

#[test]
fn packetise_section_needs_two_packets_at_184_bytes() {
    let section = numbered_section(ONE_PACKET_SECTION + 1);
    let pkts = packetise_section(PAT_PID, &section, 0);
    assert_eq!(pkts.len(), 2, "one byte past the first packet's capacity");
    assert_ne!(pkts[0][1] & 0x40, 0, "PUSI on the first packet");
    assert_eq!(pkts[1][1] & 0x40, 0, "no PUSI on the continuation");
    assert_eq!(&pkts[0][5..], &section[..ONE_PACKET_SECTION]);
    // A continuation packet has no pointer_field, so its payload starts at
    // the four-byte header.
    assert_eq!(pkts[1][4], section[ONE_PACKET_SECTION]);
    assert_eq!(
        pkts[1][5..].iter().filter(|&&b| b == 0xFF).count(),
        TS_PACKET_SIZE - 5,
        "every byte after the last section byte is 0xFF stuffing"
    );
    assert_eq!(
        [pkts[0][3] & 0x0F, pkts[1][3] & 0x0F],
        [0, 1],
        "the continuity counter increments (§2.4.3.3)"
    );
}

#[test]
fn packetise_section_splits_at_184_byte_continuations() {
    // 183 + 184 + 184 = 551 fills three packets exactly; one more byte
    // needs a fourth, whose payload is a single section byte.
    let full = numbered_section(ONE_PACKET_SECTION + 2 * (TS_PACKET_SIZE - 4));
    let pkts = packetise_section(PAT_PID, &full, 0);
    assert_eq!(pkts.len(), 3, "551 bytes is three packets");
    assert_eq!(
        &pkts[1][4..],
        &full[ONE_PACKET_SECTION..ONE_PACKET_SECTION + 184]
    );
    assert_eq!(
        pkts[2][4],
        full[ONE_PACKET_SECTION + 184],
        "the third packet starts at the 368th section byte"
    );

    let past = numbered_section(ONE_PACKET_SECTION + 2 * (TS_PACKET_SIZE - 4) + 1);
    let pkts = packetise_section(PAT_PID, &past, 0);
    assert_eq!(pkts.len(), 4, "one byte past three full packets");
    assert_eq!(
        [
            pkts[0][3] & 0x0F,
            pkts[1][3] & 0x0F,
            pkts[2][3] & 0x0F,
            pkts[3][3] & 0x0F
        ],
        [0, 1, 2, 3],
        "continuity_counter runs 0,1,2,3"
    );
}

#[test]
fn packetise_section_starts_from_the_given_counter() {
    let section = numbered_section(ONE_PACKET_SECTION + 1);
    let pkts = packetise_section(PAT_PID, &section, 15);
    assert_eq!(
        [pkts[0][3] & 0x0F, pkts[1][3] & 0x0F],
        [15, 0],
        "the counter wraps at 16 (§2.4.3.3)"
    );
}

/// `extension_descriptor_tag` of `MPEG-H_3dAudio_descriptor` (H.222.0
/// Table 2-110), as it appears on the wire in these tests.
const MPEGH_EXT_TAG_FOR_TEST: u8 = 0x08;

#[test]
fn mpegh_3daudio_descriptor_matches_real_fixture_bytes() {
    // Real Fraunhofer MPEG-H-in-TS fixture ES_info
    // (`private/fixtures/audio/mpegh/mpegh-cicp-01-baseline-32kbps-single.ts`): `3F 04 08 10 7F C1`.
    // Table 2-121 bit layout of the 3 body bytes after the 0x08 ext tag:
    //   0x10                       mpegh3daProfileLevelIndication
    //   0x7F = 0 1 111111          interactivityEnabled=0,
    //                              compatibleProfileSetsPresent=1, reserved(6 of 8)
    //   0xC1 = 11 000001           reserved(last 2 of 8), referenceChannelLayout=1
    let bytes = mpegh_3daudio_descriptor(0x10, 0x01).expect("encodes");
    assert_eq!(bytes, alloc::vec![0x3F, 0x04, 0x08, 0x10, 0x7F, 0xC1]);
}

#[test]
fn mpegh_3daudio_descriptor_fields_each_change_the_bytes() {
    // Hand-computed: profile 0x0B, layout 0x06 -> 3F 04 08 0B 7F C6.
    let bytes = mpegh_3daudio_descriptor(0x0B, 0x06).expect("encodes");
    assert_eq!(bytes, alloc::vec![0x3F, 0x04, 0x08, 0x0B, 0x7F, 0xC6]);
    assert_ne!(bytes, mpegh_3daudio_descriptor(0x10, 0x06).unwrap());
    assert_ne!(bytes, mpegh_3daudio_descriptor(0x0B, 0x01).unwrap());
}

#[test]
fn mpegh_3daudio_descriptor_layout_wider_than_six_bits_falls_back_to_zero() {
    // 0x3F is the widest representable value and is kept verbatim ...
    assert_eq!(
        mpegh_3daudio_descriptor(0x10, 0x3F).unwrap(),
        alloc::vec![0x3F, 0x04, 0x08, 0x10, 0x7F, 0xFF]
    );
    // ... 0x40 and 0xFF do not fit: the mux still succeeds, writing 0
    // (and never leaking the excess bits into the reserved run).
    for wide in [0x40u8, 0x81, 0xFF] {
        assert_eq!(
            mpegh_3daudio_descriptor(0x10, wide).unwrap(),
            alloc::vec![0x3F, 0x04, 0x08, 0x10, 0x7F, 0xC0],
            "layout {wide:#04x}"
        );
    }
}

// ── ES_info descriptor passthrough policy (issue #775) ──────────────────

#[test]
fn merge_es_info_descriptors_drops_a_truncated_tail_before_appending() {
    // A trailing ISO_639_language_descriptor declares nine body bytes but
    // carries one. Keeping it would make its length swallow the
    // synthesized registration descriptor appended after it (#4789).
    let inherited = alloc::vec![
        DESCRIPTOR_TAG_ISO_639_LANGUAGE_FOR_TEST,
        0x04,
        b'H',
        b'E',
        b'V',
        b'C',
        0x0A,
        0x09,
        0x01
    ];
    let synthesized = alloc::vec![alloc::vec![0x05, 0x04, b'D', b'O', b'V', b'I']];
    let (merged, dropped) =
        merge_es_info_descriptors(&inherited, &synthesized).expect("no overflow");
    assert_eq!(
        dropped,
        Some(DroppedDescriptor { offset: 6, len: 3 }),
        "the truncated tail is returned for a damage report"
    );
    let entries: alloc::vec::Vec<_> = RawDescriptorLoop::new(&merged).entries().collect();
    assert!(
        entries.iter().all(|e| e.is_ok()),
        "every descriptor in the merged loop must be framed: {entries:?}"
    );
    assert_eq!(
        merged,
        alloc::vec![
            DESCRIPTOR_TAG_ISO_639_LANGUAGE_FOR_TEST,
            0x04,
            b'H',
            b'E',
            b'V',
            b'C',
            0x05,
            0x04,
            b'D',
            b'O',
            b'V',
            b'I'
        ],
        "the complete descriptor survives and only the truncated tail is dropped"
    );
}

#[test]
fn merge_es_info_descriptors_denies_ca_and_preserves_order() {
    // ISO_639_language_descriptor (tag 0x0A), then a CA_descriptor (tag
    // 0x09) sandwiched in the middle, then a private descriptor (tag
    // 0x88) — proves the CA tag is excised out of the middle of the
    // loop (not just truncated off the end) and the survivors keep
    // their original relative order.
    let lang = alloc::vec![
        DESCRIPTOR_TAG_ISO_639_LANGUAGE_FOR_TEST,
        0x04,
        b'e',
        b'n',
        b'g',
        0x00
    ];
    let ca = alloc::vec![DESCRIPTOR_TAG_CA, 0x04, 0x00, 0x01, 0x00, 0x82];
    let private = alloc::vec![0x88u8, 0x02, 0xAA, 0xBB];
    let mut inherited = lang.clone();
    inherited.extend_from_slice(&ca);
    inherited.extend_from_slice(&private);

    let merged = merge_es_info_descriptors(&inherited, &[])
        .expect("no overflow")
        .0;

    let mut expected = lang;
    expected.extend_from_slice(&private);
    assert_eq!(
        merged, expected,
        "CA_descriptor must be dropped; siblings survive in source order"
    );
}

/// Local alias so the test above doesn't depend on a demux-side constant
/// this module doesn't otherwise need — ISO_639_language_descriptor's
/// tag (ETSI EN 300 468 §6.2.28) is `0x0A`.
const DESCRIPTOR_TAG_ISO_639_LANGUAGE_FOR_TEST: u8 = 0x0A;

#[test]
fn merge_es_info_descriptors_dedups_synthesized_tag_favouring_synthesized_bytes() {
    // A stale inherited MPEG-H_3dAudio_descriptor-shaped entry (tag 0x3F,
    // same extension_descriptor_tag 0x08, but a different — wrong —
    // profile-level byte), sandwiched between two unrelated survivors.
    let before = alloc::vec![0x88u8, 0x01, 0x01];
    let stale_mpegh = alloc::vec![
        DESCRIPTOR_TAG_EXTENSION,
        0x02, // body length
        MPEGH_EXT_TAG_FOR_TEST,
        0xFF, // stale/wrong profile-level
    ];
    let after = alloc::vec![0x89u8, 0x01, 0x02];
    let mut inherited = before.clone();
    inherited.extend_from_slice(&stale_mpegh);
    inherited.extend_from_slice(&after);

    let synthesized = alloc::vec![mpegh_3daudio_descriptor(0x0B, 0x01).unwrap()];
    let merged = merge_es_info_descriptors(&inherited, &synthesized)
        .expect("no overflow")
        .0;

    // Exactly one occurrence of the extension tag, holding the
    // synthesized (grounded-in-CodecConfig) bytes, not the stale
    // inherited ones; the two unrelated siblings both survive in order,
    // and the synthesized descriptor is appended after them.
    let mut expected = before;
    expected.extend_from_slice(&after);
    expected.extend_from_slice(&mpegh_3daudio_descriptor(0x0B, 0x01).unwrap());
    assert_eq!(
        merged, expected,
        "inherited duplicate of a synthesized tag must be dropped, keeping only the \
         synthesized copy, appended after the surviving unrelated siblings"
    );
    assert_eq!(
        merged
            .iter()
            .enumerate()
            .filter(|&(i, &b)| b == DESCRIPTOR_TAG_EXTENSION && i + 1 < merged.len())
            .count(),
        1,
        "extension_descriptor tag (0x3F) must appear exactly once in the merged loop"
    );
}

#[test]
fn merge_es_info_descriptors_keeps_distinct_extension_descriptor_tag_siblings() {
    // Two `extension_descriptor` (0x3F) entries that share only the
    // outer tag: the inherited one carries a *different* second-level
    // extension_descriptor_tag (0x15) than the synthesized MPEG-H one
    // (0x08, `MPEGH_EXT_TAG_FOR_TEST`). Keying dedup on 0x3F alone
    // (the pre-R4 behaviour) would wrongly collapse these two unrelated
    // registrations onto one; keyed on `(tag, extension_descriptor_tag)`
    // both must survive.
    const OTHER_EXTENSION_TAG_FOR_TEST: u8 = 0x15;
    let other_extension = alloc::vec![
        DESCRIPTOR_TAG_EXTENSION,
        0x02, // body length
        OTHER_EXTENSION_TAG_FOR_TEST,
        0xAB, // arbitrary payload byte
    ];
    let inherited = other_extension.clone();

    let synthesized = alloc::vec![mpegh_3daudio_descriptor(0x0B, 0x01).unwrap()];
    let merged = merge_es_info_descriptors(&inherited, &synthesized)
        .expect("no overflow")
        .0;

    let mut expected = other_extension;
    expected.extend_from_slice(&mpegh_3daudio_descriptor(0x0B, 0x01).unwrap());
    assert_eq!(
        merged, expected,
        "two extension_descriptor entries with distinct extension_descriptor_tag values \
         are not duplicates and must both survive"
    );
}

#[test]
fn merge_es_info_descriptors_accepts_exactly_the_cap_and_refuses_more() {
    // A 3-byte descriptor (tag 0x80, length 1, one body byte): 341 of them
    // are exactly the 1023-byte ES_info_length cap (§2.4.4.9), which a PMT
    // may state but not exceed.
    let descriptor = [0x80u8, 0x01, 0xAA];
    let at_cap: alloc::vec::Vec<u8> = core::iter::repeat_n(descriptor, 341).flatten().collect();
    assert_eq!(at_cap.len(), dvb_si::tables::pmt::MAX_DESCRIPTOR_LOOP_LEN);
    assert_eq!(
        merge_es_info_descriptors(&at_cap, &[])
            .expect("exactly at the cap is legal")
            .0,
        at_cap,
        "a loop of exactly the cap is neither truncated nor refused"
    );

    // A 4-byte descriptor makes 1024, one byte past the 10-bit maximum.
    let over = core::iter::repeat_n([0x80u8, 0x02, 0xAA, 0xBB], 256)
        .flatten()
        .collect::<alloc::vec::Vec<u8>>();
    assert_eq!(over.len(), dvb_si::tables::pmt::MAX_DESCRIPTOR_LOOP_LEN + 1);
    assert!(
        matches!(
            merge_es_info_descriptors(&over, &[]),
            Err(Error::BufferCapExceeded { .. })
        ),
        "one descriptor past the cap is an error, not a silent truncation"
    );
}

#[test]
fn merge_es_info_descriptors_overflow_returns_typed_error_not_truncated() {
    // 5 descriptors of 255 bytes each (tag + 0xFD length + 253-byte
    // body) = 1275 bytes, past the 1023-byte ES_info_length cap — using a
    // tag that is neither denied nor synthesized, so every one of them
    // would otherwise pass through.
    const BODY_LEN: u8 = 0xFD; // 253
    const N: usize = 5;
    let mut inherited = Vec::new();
    for _ in 0..N {
        inherited.push(0x80u8); // arbitrary private descriptor tag
        inherited.push(BODY_LEN);
        inherited.extend(core::iter::repeat_n(0xAAu8, BODY_LEN as usize));
    }
    assert!(
        inherited.len() > dvb_si::tables::pmt::MAX_DESCRIPTOR_LOOP_LEN,
        "test setup must actually overflow"
    );

    let result = merge_es_info_descriptors(&inherited, &[]);
    match result {
        Err(Error::BufferCapExceeded { what, cap }) => {
            assert_eq!(what, "PMT ES_info descriptor loop");
            assert_eq!(cap, dvb_si::tables::pmt::MAX_DESCRIPTOR_LOOP_LEN);
        }
        other => panic!(
            "expected Err(Error::BufferCapExceeded {{ .. }}) for an over-cap ES_info loop, \
             got {other:?} — a truncated loop would be a malformed PMT"
        ),
    }
}

/// One ES entry with a large-but-in-cap `ES_info` loop pushes the PMT's
/// overall `section_length` (fixed 9 bytes + this entry's 5-byte header +
/// descriptors + 4-byte trailing CRC) to 1022 — one past the §2.4.4.4 cap
/// of 1021. Unfixed, an out-of-spec section went on the air.
#[test]
fn pmt_section_length_past_1021_errors() {
    let plans = alloc::vec![EsPlan {
        pid: ES_PID_BASE,
        stream_id: StreamId::new(0),
        kind: EsKind::Data {
            stream_type: 0x06,
            carriage: DataCarriage::Pes,
        },
        asc: None,
        avc_sps_pps: Vec::new(),
        hevc_vps_sps_pps: Vec::new(),
        vvc_param_sets: Vec::new(),
        descriptors: alloc::vec![0u8; 1004],
    }];
    let err = build_pmt_section(ES_PID_BASE, &plans, 0).unwrap_err();
    assert!(
        matches!(
            err,
            Error::BufferCapExceeded {
                what: "PSI section_length",
                cap: dvb_si::tables::PSI_SECTION_LENGTH_MAX,
            }
        ),
        "expected BufferCapExceeded for PSI section_length, got {err:?}"
    );
}

/// The boundary: a PMT whose `section_length` is exactly 1021 (the
/// §2.4.4.4 maximum) still builds and CRCs cleanly.
#[test]
fn pmt_section_length_at_1021_succeeds() {
    let plans = alloc::vec![EsPlan {
        pid: ES_PID_BASE,
        stream_id: StreamId::new(0),
        kind: EsKind::Data {
            stream_type: 0x06,
            carriage: DataCarriage::Pes,
        },
        asc: None,
        avc_sps_pps: Vec::new(),
        hevc_vps_sps_pps: Vec::new(),
        vvc_param_sets: Vec::new(),
        descriptors: alloc::vec![0u8; 1003],
    }];
    let pmt = build_pmt_section(ES_PID_BASE, &plans, 0).unwrap();
    let section_length = (((pmt[1] & SECTION_LENGTH_HI_MASK) as usize) << 8) | pmt[2] as usize;
    assert_eq!(section_length, dvb_si::tables::PSI_SECTION_LENGTH_MAX);
    assert_eq!(crc32_mpeg2::compute(&pmt), 0);
}

/// An audio PES whose `PES_packet_length` would exceed 65535 must be
/// rejected, never clamped (audit r05-W19, §2.4.3.7): `0` ("unbounded") is
/// defined only for video.
#[test]
fn audio_pes_packet_length_past_65535_errors() {
    let plan = EsPlan {
        pid: ES_PID_BASE,
        stream_id: StreamId::new(STREAM_ID_AUDIO_BASE),
        kind: EsKind::Ac3,
        asc: None,
        avc_sps_pps: Vec::new(),
        hevc_vps_sps_pps: Vec::new(),
        vvc_param_sets: Vec::new(),
        descriptors: Vec::new(),
    };
    // Largest payload that still fits: 65535 − (3 fixed + 5 PTS) = 65527.
    const FIXED_AND_PTS: usize = 3 + 5;
    let fits = alloc::vec![0u8; u16::MAX as usize - FIXED_AND_PTS];
    let mut ok = Vec::new();
    build_pes_bytes(&plan, &fits, 0, 0, &mut ok).expect("the maximum legal PES must build");
    assert_eq!(
        u16::from_be_bytes([ok[4], ok[5]]),
        u16::MAX,
        "PES_packet_length = 65535 at the boundary"
    );

    let over = alloc::vec![0u8; fits.len() + 1];
    let mut out = Vec::new();
    let err = build_pes_bytes(&plan, &over, 0, 0, &mut out).unwrap_err();
    assert!(
        matches!(
            err,
            Error::BufferCapExceeded {
                what: "PES_packet_length",
                cap: 65535,
            }
        ),
        "one byte past the cap must be an error, got {err:?}"
    );
}

/// Video is exempt from the 16-bit `PES_packet_length`: §2.4.3.7 allows the
/// unbounded `0` form, so an access unit past 65535 bytes is legal.
#[test]
fn video_pes_packet_length_above_65535_is_unbounded() {
    let plan = EsPlan {
        pid: ES_PID_BASE,
        stream_id: StreamId::new(STREAM_ID_VIDEO_BASE),
        kind: EsKind::Avc,
        asc: None,
        avc_sps_pps: Vec::new(),
        hevc_vps_sps_pps: Vec::new(),
        vvc_param_sets: Vec::new(),
        descriptors: Vec::new(),
    };
    let big = alloc::vec![0u8; u16::MAX as usize + 1];
    let mut pes = Vec::new();
    build_pes_bytes(&plan, &big, 0, 0, &mut pes).expect("video may be unbounded");
    assert_eq!(
        u16::from_be_bytes([pes[4], pes[5]]),
        0,
        "video PES_packet_length is the unbounded 0 form"
    );
}

/// A timeline break reaches the wire as the adaptation-field
/// `discontinuity_indicator` (§2.4.3.5) on the first packet of each
/// elementary PID after it — exactly one packet per marked PID, never a
/// PSI packet, with the continuity counters still counting (§2.4.3.3).
#[test]
fn discontinuity_marks_the_next_packet_of_each_elementary_pid() {
    use crate::collect::{CollectedTrack, media_from_ts};
    use mpeg_ts::ts::TsPacket;

    const SAMPLES_BEFORE_BREAK: usize = 2;
    const SAMPLES_AFTER_BREAK: usize = 2;
    const SAMPLES: usize = SAMPLES_BEFORE_BREAK + SAMPLES_AFTER_BREAK;

    /// The facts one emitted packet carries for this test.
    struct Seen {
        pid: u16,
        pusi: bool,
        cc: u8,
        discontinuity: bool,
    }

    /// The video and audio tracks of one real capture, and their ids.
    fn pair() -> (Vec<CollectedTrack>, Vec<TrackId>) {
        let media = media_from_ts(&test_fixtures::read("ts/h264-aac.ts")).expect("demux");
        let wanted: Vec<CollectedTrack> = [true, false]
            .into_iter()
            .map(|video| {
                media
                    .tracks
                    .iter()
                    .find(|t| t.spec.config.is_video() == video)
                    .cloned()
                    .unwrap_or_else(|| panic!("the capture must carry a {video} video track"))
            })
            .collect();
        for track in &wanted {
            assert!(
                track.samples.len() >= SAMPLES,
                "the capture must carry at least {SAMPLES} samples per track"
            );
        }
        let ids = wanted.iter().map(|t| t.spec.track_id).collect();
        (wanted, ids)
    }

    /// Two samples of each track, a break on `break_on`, then two more;
    /// the packets of the resulting stream.
    fn play(break_on: Option<TrackId>) -> Vec<Seen> {
        let (tracks, _) = pair();
        let mut stage = TsMuxStage::new(None, u64::MAX, Duration::from_secs(10));
        for track in &tracks {
            stage
                .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
                .expect("announce");
        }
        let mut bytes = Vec::new();
        for index in 0..SAMPLES {
            if index == SAMPLES_BEFORE_BREAK {
                stage
                    .feed(MuxInput::Discontinuity { track: break_on }, Instant::ZERO)
                    .expect("mark the break");
            }
            for track in &tracks {
                stage
                    .feed(
                        MuxInput::Sample {
                            track: track.spec.track_id,
                            sample: track.samples[index].clone(),
                        },
                        Instant::ZERO,
                    )
                    .expect("sample");
            }
            while let Some(output) = stage.poll() {
                if let MuxOutput::Bytes(chunk) = output {
                    bytes.extend_from_slice(&chunk);
                }
            }
        }
        stage.finish().expect("finish");
        while let Some(output) = stage.poll() {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
        bytes
            .chunks_exact(TS_PACKET_SIZE)
            .map(|raw| {
                let packet = TsPacket::parse(raw).expect("a whole TS packet");
                let field = packet
                    .adaptation_field()
                    .map(|field| field.expect("the adaptation field parses"));
                Seen {
                    pid: packet.header.pid.value(),
                    pusi: packet.header.pusi,
                    cc: packet.header.continuity_counter.value(),
                    discontinuity: field.is_some_and(|field| field.discontinuity_indicator),
                }
            })
            .collect()
    }

    fn packets_on(seen: &[Seen], pid: u16) -> Vec<&Seen> {
        seen.iter().filter(|packet| packet.pid == pid).collect()
    }

    fn flagged_pids(seen: &[Seen]) -> Vec<u16> {
        let mut pids: Vec<u16> = seen
            .iter()
            .filter(|packet| packet.discontinuity)
            .map(|packet| packet.pid)
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    /// The PID's third sample packet is its first after the break: it and
    /// only it carries the indicator, and its continuity counter carries on
    /// from the packet before it rather than restarting.
    fn assert_first_after_break(seen: &[Seen], pid: u16) {
        let run = packets_on(seen, pid);
        let starts: Vec<usize> = run
            .iter()
            .enumerate()
            .filter(|(_, packet)| packet.pusi)
            .map(|(index, _)| index)
            .collect();
        assert!(
            starts.len() >= SAMPLES,
            "{pid:#06x}: one PUSI packet per sample, got {starts:?}"
        );
        let marked = starts[SAMPLES_BEFORE_BREAK];
        let flagged: Vec<usize> = run
            .iter()
            .enumerate()
            .filter(|(_, packet)| packet.discontinuity)
            .map(|(index, _)| index)
            .collect();
        assert_eq!(
            flagged,
            alloc::vec![marked],
            "{pid:#06x}: only the first post-break packet is marked"
        );
        assert_eq!(
            run[marked].cc,
            (run[marked - 1].cc + 1) & CC_MASK,
            "{pid:#06x}: the continuity counter keeps counting across the break"
        );
    }

    let (_, ids) = pair();
    let seen = play(None);
    let es: Vec<u16> = {
        let mut pids: Vec<u16> = seen
            .iter()
            .map(|packet| packet.pid)
            .filter(|&pid| pid != PAT_PID.value() && pid != PMT_PID.value())
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    };
    assert_eq!(
        es.len(),
        2,
        "one video and one audio elementary PID: {es:?}"
    );
    for &pid in &es {
        assert_first_after_break(&seen, pid);
    }
    for pid in [PAT_PID.value(), PMT_PID.value()] {
        assert!(
            packets_on(&seen, pid)
                .iter()
                .all(|packet| !packet.discontinuity),
            "{pid:#06x}: a PSI packet is never marked"
        );
    }
    assert_eq!(flagged_pids(&seen), es, "the break marks every track");

    let video_only = play(Some(ids[0]));
    let audio_only = play(Some(ids[1]));
    let video_pid = flagged_pids(&video_only);
    let audio_pid = flagged_pids(&audio_only);
    assert_eq!(video_pid.len(), 1, "the video break marks one PID");
    assert_eq!(audio_pid.len(), 1, "the audio break marks one PID");
    assert_ne!(video_pid[0], audio_pid[0], "each break marks its own PID");
    for (pid, seen) in [(video_pid[0], &video_only), (audio_pid[0], &audio_only)] {
        assert_first_after_break(seen, pid);
        for &other in es.iter().filter(|&&other| other != pid) {
            assert!(
                packets_on(seen, other)
                    .iter()
                    .all(|packet| !packet.discontinuity),
                "{other:#06x}: a per-track break leaves the other PID unmarked"
            );
        }
    }
}

/// A truncated inherited descriptor dropped from a PMT `ES_info` loop is
/// reported through the stage's damage channel, not silently discarded.
#[test]
fn a_truncated_es_info_descriptor_is_stage_damage() {
    let mut stage = TsMuxStage::new(None, u64::MAX, Duration::ZERO);
    let mut spec = TrackSpec::new(
        TrackId::new(1),
        Timescale::new(90_000).expect("valid timescale"),
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        },
    );
    spec.es_info_descriptors = alloc::vec![0x0A, 0x09, 0x01];
    stage
        .feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
        .expect("a track with a malformed descriptor loop is carried");
    assert!(
        stage.take_damage().is_some_and(|damage| {
            damage.kind() == DamageKind::MetadataSkipped
                && damage.location().track() == Some(TrackId::new(1))
        }),
        "the dropped descriptor tail must be reported"
    );
}

#[test]
fn pid_space_exhaustion_is_a_typed_error() {
    let mut stage = TsMuxStage::new(None, u64::MAX, Duration::ZERO);
    stage.ids.next_pid = 0x2000;
    let spec = TrackSpec::new(
        TrackId::new(1),
        Timescale::new(90_000).expect("valid timescale"),
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: DataCarriage::Pes,
            },
        },
    );
    let err = stage
        .feed(
            MuxInput::Track(Box::new(spec)),
            Instant::after_epoch(Duration::ZERO),
        )
        .expect_err("no elementary PID left");
    assert_eq!(format!("{err:?}"), "PidSpaceExhausted");
}

/// The Vec-based insertion/release the VecDeque replaced, kept as an
/// executable oracle: equal keys must keep insertion order in both.
fn oracle_insert(
    pending: &mut Vec<TaggedPacket>,
    sort_key: u64,
    track_index: u32,
    packet: [u8; TS_PACKET_SIZE],
    psi: bool,
) {
    let at =
        pending.partition_point(|held| (held.order, held.track_index) <= (sort_key, track_index));
    pending.insert(
        at,
        TaggedPacket {
            order: sort_key,
            track_index,
            packet,
            psi,
        },
    );
}

fn oracle_release(pending: &mut Vec<TaggedPacket>, limit: u64, out: &mut Vec<Vec<u8>>) {
    let ready = pending.partition_point(|held| held.order <= limit);
    for held in pending.drain(..ready) {
        out.push(held.packet.to_vec());
    }
}

fn release_new(pending: &mut VecDeque<TaggedPacket>, limit: u64, out: &mut Vec<Vec<u8>>) {
    let ready = insertion_point(pending, (limit, TIELESS));
    for held in pending.drain(..ready) {
        out.push(held.packet.to_vec());
    }
}

#[test]
fn vecdeque_pending_matches_vec_oracle_with_stable_equal_keys() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    let mut work: Vec<(u64, u32, [u8; TS_PACKET_SIZE])> = Vec::new();
    for _ in 0..512 {
        let word = next();
        let key = word % 23;
        let track = (word >> 32) % 4;
        let mut packet = [0u8; TS_PACKET_SIZE];
        for byte in &mut packet {
            *byte = (next() & 0xFF) as u8;
        }
        work.push((key, track as u32, packet));
    }
    let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
        .expect("fixture demuxes");
    for (track, collected) in media.tracks.iter().enumerate() {
        for sample in &collected.samples {
            let key = sample
                .timing
                .and_then(|timing| timing.dts())
                .unwrap_or_default()
                .unsigned_abs();
            let mut packet = [0u8; TS_PACKET_SIZE];
            packet[0] = sample.data.first().copied().unwrap_or_default();
            // Real sample keys arrive in each track's own order, not a
            // globally sorted one; PSI markers are interleaved below.
            work.push((key, track as u32, packet));
        }
    }
    let mut old: Vec<TaggedPacket> = Vec::new();
    let mut new: VecDeque<TaggedPacket> = VecDeque::new();
    let mut old_out = Vec::new();
    let mut new_out = Vec::new();
    let mut limit = 0u64;
    for (index, (key, track, packet)) in work.into_iter().enumerate() {
        oracle_insert(&mut old, key, track, packet, false);
        insert_packet(&mut new, key, track, packet);
        if index % 37 == 36 {
            let stuffing = [STUFFING_BYTE; TS_PACKET_SIZE];
            oracle_insert(&mut old, key, TIELESS, stuffing, true);
            insert_psi_marker(&mut new, key, TIELESS);
        }
        if index % 64 == 63 {
            limit = limit.saturating_add(3);
            oracle_release(&mut old, limit, &mut old_out);
            release_new(&mut new, limit, &mut new_out);
            assert_eq!(
                old_out, new_out,
                "release order drifted after {index} insertions"
            );
        }
    }
    oracle_release(&mut old, u64::MAX, &mut old_out);
    release_new(&mut new, u64::MAX, &mut new_out);
    assert_eq!(old_out.len(), new_out.len());
    assert_eq!(
        old_out, new_out,
        "release order drifted from the Vec oracle"
    );
}
