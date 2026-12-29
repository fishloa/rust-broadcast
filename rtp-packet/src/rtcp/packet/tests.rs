use super::*;

#[test]
fn padding_longer_than_the_body_is_rejected() {
    let padding = RtcpPadding::from_wire(&[0, 0, 2], true, "padding")
        .expect("read")
        .expect("padding");
    assert!(split_padding(&[0], Some(&padding)).is_err());
}

#[test]
fn padding_with_fill_keeps_the_fill_and_derives_the_count() {
    let padding = RtcpPadding::with_fill(&[0, 0, 7]).expect("fill");
    assert_eq!(padding.octets(), [0, 0, 7, 4]);
    assert_eq!(padding.fill(), [0, 0, 7]);
    assert!(!padding.is_zero_fill());
    assert!(
        RtcpPadding::with_fill(&[0, 0, 0])
            .expect("zero")
            .is_zero_fill()
    );
    assert!(RtcpPadding::with_fill(&[0; 255]).is_err());
}

use alloc::string::ToString;
use alloc::vec;

#[test]
fn padding_count_reads_the_last_octet() {
    assert_eq!(padding_count(&[0xAA, 0, 0, 3]), Ok(3));
}

#[test]
fn padding_count_rejects_zero_oversize_and_empty() {
    assert_eq!(
        padding_count(&[1, 2, 0]),
        Err(PaddingCountError { count: 0, body: 3 })
    );
    assert_eq!(
        padding_count(&[1, 2, 9]),
        Err(PaddingCountError { count: 9, body: 3 })
    );
    assert_eq!(
        padding_count(&[]),
        Err(PaddingCountError { count: 0, body: 0 })
    );
    assert_eq!(padding_count(&[0, 0, 3]), Ok(3));
}

fn sample_block(ssrc: u32, jitter: u32, cumulative: i32) -> ReportBlock {
    ReportBlock {
        ssrc: Ssrc::new(ssrc),
        fraction_lost: 12,
        cumulative_lost: cumulative,
        ext_highest_seq: ExtendedSeqNo::new(0x0001_2345),
        jitter,
        lsr: 0xAABB_CCDD,
        dlsr: 0x0000_1000,
    }
}

fn sample_sr() -> SenderReport {
    SenderReport {
        ssrc: Ssrc::new(0x1122_3344),
        ntp_msw: 0xE0E1_E2E3,
        ntp_lsw: 0x1020_3040,
        rtp_timestamp: 0x0009_0000,
        packet_count: 4321,
        octet_count: 999_999,
        report_blocks: vec![
            sample_block(0xAAAA_AAAA, 500, 17),
            sample_block(0xBBBB_BBBB, 750, -3),
        ],
        profile_extensions: Vec::new(),
        padding: None,
    }
}

#[test]
fn report_block_round_trip() {
    let b = sample_block(0xDEAD_BEEF, 4242, -5);
    let bytes = b.try_to_bytes().unwrap();
    assert_eq!(bytes.len(), REPORT_BLOCK_LEN);
    let parsed = ReportBlock::parse(&bytes).unwrap();
    assert_eq!(parsed, b);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
}

/// #1129: an out-of-range `cumulative_lost` is rejected, not wrapped.
#[test]
fn report_block_cumulative_lost_out_of_range_rejected() {
    for v in [0x80_0000_i32, -0x80_0001, i32::MAX, i32::MIN] {
        let b = sample_block(1, 0, v);
        let mut buf = [0u8; REPORT_BLOCK_LEN];
        assert!(
            matches!(b.serialize_into(&mut buf), Err(Error::InvalidValue(..))),
            "cumulative_lost {v}"
        );
    }
}

#[test]
fn report_block_negative_cumulative_lost() {
    // Negative cumulative lost must survive the 24-bit signed field.
    for v in [-1_i32, -2, -100, -0x80_0000, 0, 5, 0x7F_FFFF] {
        let b = sample_block(1, 0, v);
        let parsed = ReportBlock::parse(&b.try_to_bytes().unwrap()).unwrap();
        assert_eq!(parsed.cumulative_lost, v, "cumulative_lost {v} round-trip");
    }
}

#[test]
fn sr_round_trip_and_header_layout() {
    let sr = sample_sr();
    let bytes = sr.try_to_bytes().unwrap();
    // V=2 in top 2 bits, RC=2 in low 5 bits.
    assert_eq!(bytes[0] >> 6, 2);
    assert_eq!(bytes[0] & 0x1F, 2);
    // PT byte == 200.
    assert_eq!(bytes[1], PT_SENDER_REPORT);
    // length field == total_words − 1.
    let total_words = bytes.len() / 4;
    assert_eq!(
        u16::from_be_bytes([bytes[2], bytes[3]]) as usize,
        total_words - 1
    );
    let parsed = SenderReport::parse(&bytes).unwrap();
    assert_eq!(parsed, sr);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
}

#[test]
fn sr_two_report_blocks_boundary() {
    let sr = sample_sr();
    assert_eq!(sr.report_blocks.len(), 2);
    let bytes = sr.try_to_bytes().unwrap();
    // 4 (hdr) + 24 (sender info incl ssrc) + 2*24 = 76 bytes = 19 words.
    assert_eq!(bytes.len(), 4 + 24 + 2 * REPORT_BLOCK_LEN);
    assert_eq!(bytes.len() % 4, 0);
    let parsed = SenderReport::parse(&bytes).unwrap();
    assert_eq!(parsed.report_blocks.len(), 2);
    assert_eq!(
        u16::from_be_bytes([bytes[2], bytes[3]]) as usize,
        bytes.len() / 4 - 1
    );
}

// RFC 3550 §6.4.1/§6.4.2: profile-specific extensions follow the blocks.
#[test]
fn sr_rr_profile_extensions_round_trip() {
    let ext = vec![0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4];
    let sr = sample_sr().with_profile_extensions(ext.clone());
    let bytes = sr.try_to_bytes().unwrap();
    assert_eq!(bytes.len(), 4 + 24 + 2 * REPORT_BLOCK_LEN + 8);
    assert_eq!(&bytes[bytes.len() - 8..], &ext[..]);
    assert_eq!(
        u16::from_be_bytes([bytes[2], bytes[3]]) as usize,
        bytes.len() / 4 - 1
    );
    let parsed = SenderReport::parse(&bytes).unwrap();
    assert_eq!(parsed.profile_extensions, ext);
    assert_eq!(parsed, sr);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

    let rr = ReceiverReport::new(Ssrc::new(0x0102_0304), vec![sample_block(1, 2, 3)])
        .with_profile_extensions(ext.clone());
    let bytes = rr.try_to_bytes().unwrap();
    let parsed = ReceiverReport::parse(&bytes).unwrap();
    assert_eq!(parsed.profile_extensions, ext);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

    // RR with zero blocks and only extensions (count 0).
    let rr = ReceiverReport::new(Ssrc::new(9), vec![]).with_profile_extensions(vec![7; 4]);
    let bytes = rr.try_to_bytes().unwrap();
    assert_eq!(ReceiverReport::parse(&bytes).unwrap(), rr);
}

#[test]
fn profile_extensions_not_word_multiple_rejected() {
    let sr = sample_sr().with_profile_extensions(vec![1, 2, 3]);
    let mut buf = vec![0u8; 256];
    assert!(matches!(
        sr.serialize_into(&mut buf),
        Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
            field: "profile_extensions_len",
            ..
        }))
    ));
    let rr = ReceiverReport::new(Ssrc::new(1), vec![]).with_profile_extensions(vec![1; 5]);
    assert!(matches!(
        rr.serialize_into(&mut buf),
        Err(Error::InvalidValue(..))
    ));

    // Parse side: a well-formed packet whose trailing bytes are not a
    // multiple of 4 after padding strip (P=1, 4 trailing bytes with the
    // last = pad count 3 leaves 1 byte).
    let mut bytes = ReceiverReport::new(Ssrc::new(1), vec![])
        .try_to_bytes()
        .unwrap();
    bytes.extend_from_slice(&[0xAA, 0, 0, 3]);
    bytes[0] |= 0x20; // P bit
    bytes[3] += 1; // length in words
    assert!(matches!(
        ReceiverReport::parse(&bytes),
        Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
            field: "profile_extensions_len",
            ..
        }))
    ));
}

#[test]
fn trailing_bytes_after_blocks_are_kept_not_dropped() {
    // RC=0 RR with 4 trailing "garbage" bytes: preserved verbatim.
    let mut bytes = ReceiverReport::new(Ssrc::new(1), vec![])
        .try_to_bytes()
        .unwrap();
    bytes.extend_from_slice(&[0x13, 0x37, 0xC0, 0xDE]);
    bytes[3] += 1;
    let rr = ReceiverReport::parse(&bytes).unwrap();
    assert_eq!(rr.profile_extensions, [0x13, 0x37, 0xC0, 0xDE]);
    assert_eq!(rr.try_to_bytes().unwrap(), bytes);
}

#[test]
fn rr_round_trip() {
    let rr = ReceiverReport {
        ssrc: Ssrc::new(0x0102_0304),
        report_blocks: vec![sample_block(0xCAFE_BABE, 33, -7)],
        profile_extensions: Vec::new(),
        padding: None,
    };
    let bytes = rr.try_to_bytes().unwrap();
    assert_eq!(bytes[1], PT_RECEIVER_REPORT);
    let parsed = ReceiverReport::parse(&bytes).unwrap();
    assert_eq!(parsed, rr);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
}

#[test]
fn sdes_round_trip_cname_tool() {
    let sdes = SourceDescription {
        chunks: vec![SdesChunk {
            source: 0x1234_5678,
            items: vec![
                SdesItem {
                    item_type: SdesItemType::CName,
                    text: "alice@example.com".to_string(),
                },
                SdesItem {
                    item_type: SdesItemType::Tool,
                    text: "transmux/1.0".to_string(),
                },
            ],
        }],
        padding: None,
    };
    let bytes = sdes.try_to_bytes().unwrap();
    assert_eq!(bytes[1], PT_SOURCE_DESCRIPTION);
    assert_eq!(bytes.len() % 4, 0);
    let parsed = SourceDescription::parse(&bytes).unwrap();
    assert_eq!(parsed, sdes);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
}

/// Audit #2751: an item whose type is the type-0 terminator, or an `Unknown`
/// carrying a defined code, is refused on serialize instead of emitting a
/// mis-framing or non-canonical item-type byte.
#[test]
fn sdes_item_type_rejects_terminator_and_noncanonical_unknown() {
    // Type-0 terminator as an item type.
    let sdes = SourceDescription {
        chunks: vec![SdesChunk {
            source: 1,
            items: vec![SdesItem {
                item_type: SdesItemType::Unknown(0),
                text: String::new(),
            }],
        }],
        padding: None,
    };
    let mut buf = vec![0u8; sdes.serialized_len()];
    assert!(matches!(
        sdes.serialize_into(&mut buf),
        Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
            field: "sdes_item_type",
            ..
        }))
    ));

    // `Unknown(1)` is non-canonical (1 is the defined CNAME code).
    let sdes = SourceDescription {
        chunks: vec![SdesChunk {
            source: 1,
            items: vec![SdesItem {
                item_type: SdesItemType::Unknown(1),
                text: String::new(),
            }],
        }],
        padding: None,
    };
    let mut buf = vec![0u8; sdes.serialized_len()];
    assert!(matches!(
        sdes.serialize_into(&mut buf),
        Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
            field: "sdes_item_type",
            ..
        }))
    ));

    // A genuine unknown code (outside 0..=8) round-trips.
    let sdes = SourceDescription {
        chunks: vec![SdesChunk {
            source: 1,
            items: vec![SdesItem {
                item_type: SdesItemType::Unknown(9),
                text: "x".to_string(),
            }],
        }],
        padding: None,
    };
    let bytes = sdes.try_to_bytes().unwrap();
    assert_eq!(SourceDescription::parse(&bytes).unwrap(), sdes);
    assert_eq!(sdes.try_to_bytes().unwrap(), bytes);
}

/// Audit #2751: bytes after the declared SDES chunk count are refused,
/// rather than silently dropped.
#[test]
fn sdes_trailing_bytes_after_declared_chunks_are_rejected() {
    let sdes = SourceDescription {
        chunks: vec![SdesChunk {
            source: 1,
            items: vec![],
        }],
        padding: None,
    };
    let mut bytes = sdes.try_to_bytes().unwrap();
    // Append a whole extra word that no chunk covers.
    bytes.extend_from_slice(&[0, 0, 0, 0]);
    bytes[3] += 1;
    assert!(matches!(
        SourceDescription::parse(&bytes),
        Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
            field: "sdes_chunk_count",
            ..
        }))
    ));
}

#[test]
fn bye_round_trip_with_reason() {
    let bye = Bye {
        sources: vec![0x1111_1111, 0x2222_2222],
        reason: Some("teardown".to_string()),
        padding: None,
    };
    let bytes = bye.try_to_bytes().unwrap();
    assert_eq!(bytes[1], PT_BYE);
    assert_eq!(bytes[0] & 0x1F, 2); // SC = 2
    assert_eq!(bytes.len() % 4, 0);
    let parsed = Bye::parse(&bytes).unwrap();
    assert_eq!(parsed, bye);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
}

#[test]
fn bye_round_trip_no_reason() {
    let bye = Bye {
        sources: vec![0xABCD_0000],
        reason: None,
        padding: None,
    };
    let parsed = Bye::parse(&bye.try_to_bytes().unwrap()).unwrap();
    assert_eq!(parsed, bye);
}

// Regression (audit run-09 RTCP-W1): a padded BYE's trailing padding
// octets must not be misread as the reason-length octet. Hand-built
// because this codec never emits `P=1` (a documented decode-completeness
// gap; padding is on the parse side only).
#[test]
fn bye_padding_is_stripped_not_misread_as_reason() {
    // V=2,P=1,SC=1 | PT=BYE | length=2 (3 words: hdr+source+padding)
    // source=0x11223344 | padding: 3 zero bytes + count byte 4
    let bytes: [u8; 12] = [
        0b1010_0001,
        PT_BYE,
        0x00,
        0x02,
        0x11,
        0x22,
        0x33,
        0x44,
        0x00,
        0x00,
        0x00,
        0x04,
    ];
    let bye = Bye::parse(&bytes).unwrap();
    assert_eq!(bye.sources, vec![0x1122_3344]);
    assert_eq!(
        bye.reason, None,
        "the first padding byte must not be read as a reason length"
    );
}

// Regression (audit run-09 RTCP-W1): a padded APP's trailing padding
// octets must not leak into `data`.
#[test]
fn app_padding_is_stripped_from_data() {
    // V=2,P=1,RC(subtype)=0 | PT=APP | length=4 (5 words: hdr+ssrc+name+data+padding)
    // ssrc=0x11223344 | name="TEST" | data=DE AD BE EF | padding: 3 zero bytes + count byte 4
    let bytes: [u8; 20] = [
        0b1010_0000,
        PT_APP,
        0x00,
        0x04,
        0x11,
        0x22,
        0x33,
        0x44,
        b'T',
        b'E',
        b'S',
        b'T',
        0xDE,
        0xAD,
        0xBE,
        0xEF,
        0x00,
        0x00,
        0x00,
        0x04,
    ];
    let app = App::parse(&bytes).unwrap();
    assert_eq!(app.ssrc.get(), 0x1122_3344);
    assert_eq!(&app.name, b"TEST");
    assert_eq!(
        app.data,
        vec![0xDE, 0xAD, 0xBE, 0xEF],
        "the padding bytes must not leak into data"
    );
}

#[test]
fn app_round_trip() {
    let app = App {
        subtype: 3,
        ssrc: Ssrc::new(0x9988_7766),
        name: *b"TMUX",
        data: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04],
        padding: None,
    };
    let bytes = app.try_to_bytes().unwrap();
    assert_eq!(bytes[1], PT_APP);
    assert_eq!(bytes[0] & 0x1F, 3); // subtype in RC field
    let parsed = App::parse(&bytes).unwrap();
    assert_eq!(parsed, app);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
}

#[test]
fn sr_mutation_bites_packet_count() {
    let sr = sample_sr();
    let mut bytes = sr.try_to_bytes().unwrap();
    let orig = SenderReport::parse(&bytes).unwrap();
    // packet_count lives at offset 4(hdr)+16 = 20.
    let pc_off = RTCP_HEADER_LEN + 16;
    bytes[pc_off] ^= 0xFF;
    let mutated = SenderReport::parse(&bytes).unwrap();
    assert_ne!(mutated.packet_count, orig.packet_count);
    // The mutated value re-serializes to the mutated bytes.
    assert_eq!(mutated.try_to_bytes().unwrap(), bytes);
}

#[test]
fn report_block_mutation_bites_jitter() {
    let mut sr = sample_sr();
    sr.report_blocks[0].jitter = 500;
    let before = sr.try_to_bytes().unwrap();
    sr.report_blocks[0].jitter = 999;
    let after = sr.try_to_bytes().unwrap();
    assert_ne!(before, after);
    let parsed = SenderReport::parse(&after).unwrap();
    assert_eq!(parsed.report_blocks[0].jitter, 999);
}

#[test]
fn compound_sr_sdes_round_trip() {
    let sdes = SourceDescription {
        chunks: vec![SdesChunk {
            source: 0x1122_3344,
            items: vec![SdesItem {
                item_type: SdesItemType::CName,
                text: "cn".to_string(),
            }],
        }],
        padding: None,
    };
    let cp = CompoundPacket::new(vec![
        RtcpPacket::SenderReport(sample_sr()),
        RtcpPacket::SourceDescription(sdes),
    ])
    .unwrap();
    let bytes = cp.try_to_bytes().unwrap();
    let parsed = CompoundPacket::parse(&bytes).unwrap();
    assert_eq!(parsed.packets.len(), 2);
    assert_eq!(parsed, cp);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
}

#[test]
fn compound_must_start_with_report() {
    // A BYE-first compound is rejected on construction.
    let err = CompoundPacket::new(vec![RtcpPacket::Bye(Bye {
        sources: vec![1],
        reason: None,
        padding: None,
    })]);
    assert!(matches!(
        &(err),
        Err(crate::rtcp::error::Error::InvalidValue(..))
    ));
    // And on parse: hand-build a BYE packet and try to parse as compound.
    let bye = Bye {
        sources: vec![1],
        reason: None,
        padding: None,
    };
    let bytes = bye.try_to_bytes().unwrap();
    assert!(matches!(
        &(CompoundPacket::parse(&bytes)),
        Err(crate::rtcp::error::Error::InvalidValue(..))
    ));
}

#[test]
fn any_packet_dispatch() {
    let bytes = sample_sr().try_to_bytes().unwrap();
    let any = RtcpPacket::parse(&bytes).unwrap();
    assert_eq!(any.packet_type(), RtcpPacketType::SenderReport);
    assert_eq!(any.name(), "SR");
    assert_eq!(any.try_to_bytes().unwrap(), bytes);
}

#[test]
fn packet_type_display() {
    assert_eq!(RtcpPacketType::SenderReport.to_string(), "SR");
    assert_eq!(RtcpPacketType::Unknown(207).to_string(), "reserved(0xCF)");
    assert_eq!(SdesItemType::CName.to_string(), "CNAME");
}

#[test]
fn app_oversized_payload_rejected_not_wrapped() {
    // total_len = 12 (header + ssrc/name) + data.len(); pick data.len() so
    // total_len/WORD_LEN - 1 overflows u16 (> 65535) instead of silently
    // wrapping via `as u16` truncation.
    let app = App {
        subtype: 0,
        ssrc: Ssrc::new(1),
        name: *b"BIGP",
        data: vec![0u8; 262_136],
        padding: None,
    };
    let len = app.serialized_len();
    let mut buf = vec![0u8; len];
    let err = app.serialize_into(&mut buf).unwrap_err();
    assert!(matches!(
        err,
        Error::InvalidValue(broadcast_core::error::InvalidValue {
            field: "rtcp_length",
            ..
        })
    ));
}

#[test]
fn rejects_bad_version() {
    let mut bytes = sample_sr().try_to_bytes().unwrap();
    bytes[0] = 0x40; // V=1
    assert!(matches!(
        &(SenderReport::parse(&bytes)),
        Err(crate::rtcp::error::Error::InvalidValue(..))
    ));
}

/// Release audit: a packet with `P=1` and trailing padding octets must
/// round-trip byte-identical (the parse used to drop the P bit, so the
/// re-serialization wrote `P=0` and differed). The bytes are a padded PLI now
/// that PLI is typed; the padded `Unknown` path keeps its own test below.
#[test]
fn padded_psfb_pli_round_trips_byte_identical_to_its_padded_input() {
    // V=2, P=1, FMT=1, PT=206 (PSFB), length=2 words: 4 hdr + 8 body.
    let bytes = [
        0xA1, 0xCE, 0x00, 0x03, // header, P=1
        0x00, 0x00, 0x00, 0x01, // sender SSRC
        0x00, 0x00, 0x00, 0x04, // media SSRC
        0x00, 0x00, 0x00, 0x04, // 3 pad zeros + count=4
    ];
    let p = RtcpPacket::parse(&bytes).unwrap();
    // P=1, FMT=1, PT=206 and three words is a padded PLI now that PLI is
    // typed: the padding is carried separately and the packet is written back
    // as the three-word PLI (RFC 4585 §6.3.1.2).
    match &p {
        RtcpPacket::PayloadFeedback(PayloadFeedback::PictureLossIndication(pli)) => {
            assert_eq!(pli.padding, Some(RtcpPadding::new(4).unwrap()));
        }
        other => panic!("expected a padded PLI, got {other:?}"),
    }
    assert_eq!(
        p,
        RtcpPacket::PayloadFeedback(PayloadFeedback::PictureLossIndication(
            PictureLossIndication {
                sender_ssrc: Ssrc::new(0x0000_0001),
                media_ssrc: Ssrc::new(0x0000_0004),
                padding: Some(RtcpPadding::new(4).unwrap()),
            }
        ))
    );
    let written = p.try_to_bytes().unwrap();
    assert_eq!(&written[..8], &[0x81, PT_PSFB, 0, 2, 0, 0, 0, 1]);
    assert_eq!(&written[8..], &[0, 0, 0, 4]);
    assert_eq!(
        PictureLossIndication::parse(&written).unwrap(),
        PictureLossIndication::new(Ssrc::new(1), Ssrc::new(4))
    );
}

/// A padded packet of an unmodelled payload type keeps its padding verbatim.
#[test]
fn unknown_padded_packet_round_trips_byte_identical() {
    // V=2, P=1, count=0, PT=207 (XR), length=2 words: 4 hdr + 8 body.
    let bytes = [
        0xA0, 207, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x04,
    ];
    let p = RtcpPacket::parse(&bytes).unwrap();
    match &p {
        RtcpPacket::Unknown {
            packet_type,
            padding,
            payload,
            ..
        } => {
            assert_eq!(*packet_type, 207);
            assert!(*padding);
            assert_eq!(payload.len(), 8);
        }
        other => panic!("expected Unknown, got {other:?}"),
    }
    assert_eq!(p.try_to_bytes().unwrap(), bytes);
    assert_eq!(RtcpPacket::parse(&p.try_to_bytes().unwrap()).unwrap(), p);
}

/// `Unknown` is the verbatim variant: a modelled `PT` may be carried in it
/// and is written back as it was read.
#[test]
fn unknown_carries_a_modelled_pt_verbatim() {
    for pt in PT_SENDER_REPORT..=PT_RTPFB {
        let p = RtcpPacket::Unknown {
            packet_type: pt,
            count: 3,
            padding: false,
            payload: vec![0xAB; 4],
        };
        let bytes = p.try_to_bytes().unwrap();
        assert_eq!(bytes[1], pt, "pt {pt}");
        assert_eq!(bytes[0] & RTCP_COUNT_MASK, 3, "pt {pt}");
    }
}

fn sdes_cname_bytes() -> Vec<u8> {
    SourceDescription {
        chunks: vec![SdesChunk {
            source: 7,
            items: vec![SdesItem {
                item_type: SdesItemType::CName,
                text: String::from("a@b"),
            }],
        }],
        padding: None,
    }
    .try_to_bytes()
    .unwrap()
}

#[test]
fn lenient_parse_keeps_a_malformed_sub_packet_in_place_and_reports_it() {
    let mut wire = sample_sr().try_to_bytes().unwrap();
    let sdes_at = wire.len();
    wire.extend_from_slice(&sdes_cname_bytes());
    let bad_at = wire.len();
    wire.extend_from_slice(&[0x81, PT_RECEIVER_REPORT, 0, 1, 0, 0, 0, 0]);
    let tail_at = wire.len();
    wire.extend_from_slice(&sdes_cname_bytes());

    let parsed = CompoundPacket::parse_lenient(&wire).unwrap();
    assert_eq!(parsed.compound.packets.len(), 4);
    assert!(matches!(
        parsed.compound.packets[2],
        RtcpPacket::Unknown {
            packet_type: PT_RECEIVER_REPORT,
            ..
        }
    ));
    assert!(matches!(
        parsed.compound.packets[3],
        RtcpPacket::SourceDescription(_)
    ));
    assert_eq!(parsed.damage.len(), 1);
    let range = parsed.damage[0].location().byte_range().unwrap();
    assert_eq!((range.offset(), range.len()), (bad_at as u64, 8));
    assert!(sdes_at < bad_at && bad_at < tail_at);
    assert_eq!(parsed.compound.try_to_bytes().unwrap(), wire);
    assert!(CompoundPacket::parse_strict(&wire).is_err());
    assert_eq!(CompoundPacket::parse(&wire).unwrap(), parsed.compound);
}

#[test]
fn lenient_parse_of_a_malformed_leading_report_still_opens_a_compound() {
    let mut wire = vec![0x80, PT_SENDER_REPORT, 0, 1, 0, 0, 0, 0];
    wire.extend_from_slice(&sdes_cname_bytes());
    let parsed = CompoundPacket::parse_lenient(&wire).unwrap();
    assert!(matches!(
        parsed.compound.packets[0],
        RtcpPacket::Unknown {
            packet_type: PT_SENDER_REPORT,
            ..
        }
    ));
    assert_eq!(parsed.compound.try_to_bytes().unwrap(), wire);
}

#[test]
fn lenient_parse_types_rtpfb_and_keeps_non_zero_padding_fill() {
    let sr = sample_sr().with_padding(RtcpPadding::with_fill(&[1, 2, 3]).unwrap());
    let mut wire = sr.try_to_bytes().unwrap();
    wire.extend_from_slice(&[0x80 | 15, PT_RTPFB, 0, 3]);
    wire.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0xAA, 0xBB, 0xCC, 0xDD]);
    wire.extend_from_slice(&[0x81, PT_RTPFB, 0, 3, 0, 0, 0, 1, 0, 0, 0, 2, 0, 5, 0, 0]);

    let parsed = CompoundPacket::parse_lenient(&wire).unwrap();
    assert!(parsed.damage.is_empty());
    match &parsed.compound.packets[0] {
        RtcpPacket::SenderReport(sr) => {
            assert_eq!(sr.padding.as_ref().unwrap().fill(), [1, 2, 3])
        }
        other => panic!("expected SR, got {other:?}"),
    }
    match &parsed.compound.packets[1] {
        RtcpPacket::TransportFeedback(TransportFeedback::Other(fb)) => {
            assert_eq!(fb.fmt, 15);
            assert_eq!(fb.fci, [0xAA, 0xBB, 0xCC, 0xDD]);
        }
        other => panic!("expected other feedback, got {other:?}"),
    }
    match &parsed.compound.packets[2] {
        RtcpPacket::TransportFeedback(TransportFeedback::GenericNack(nack)) => {
            assert_eq!(nack.entries, [NackFci { pid: 5, blp: 0 }]);
        }
        other => panic!("expected Generic NACK, got {other:?}"),
    }
    assert_eq!(parsed.compound.try_to_bytes().unwrap(), wire);
}

#[test]
fn lenient_parse_still_refuses_what_cannot_be_framed() {
    let mut wire = sample_sr().try_to_bytes().unwrap();
    wire.extend_from_slice(&[0x80, PT_RECEIVER_REPORT, 0, 9]);
    assert!(CompoundPacket::parse_lenient(&wire).is_err());
    assert!(CompoundPacket::parse_lenient(&[0x80, PT_SENDER_REPORT]).is_err());
}

/// Audit #2742: a typed packet that carries trailing padding re-serializes
/// byte-identically (the padding octets and the `P` bit are preserved),
/// rather than re-emitting the packet unpadded.
#[test]
fn padded_typed_packets_round_trip_byte_identical() {
    let sr = sample_sr().with_padding(RtcpPadding::new(4).unwrap());
    let bytes = sr.try_to_bytes().unwrap();
    assert_eq!(bytes[0] & RTCP_PADDING_MASK, RTCP_PADDING_MASK);
    assert_eq!(bytes.len(), 4 + 24 + 2 * REPORT_BLOCK_LEN + 4);
    assert_eq!(&bytes[bytes.len() - 4..], &[0, 0, 0, 4]);
    let parsed = SenderReport::parse(&bytes).unwrap();
    assert_eq!(parsed, sr);
    assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

    let rr = ReceiverReport::new(Ssrc::new(0x0102_0304), vec![sample_block(1, 2, 3)])
        .with_padding(RtcpPadding::new(8).unwrap());
    let bytes = rr.try_to_bytes().unwrap();
    assert_eq!(bytes[bytes.len() - 1], 8);
    assert_eq!(ReceiverReport::parse(&bytes).unwrap(), rr);
    assert_eq!(rr.try_to_bytes().unwrap(), bytes);

    let sdes = SourceDescription {
        chunks: vec![SdesChunk {
            source: 1,
            items: vec![SdesItem {
                item_type: SdesItemType::CName,
                text: "a".to_string(),
            }],
        }],
        padding: Some(RtcpPadding::new(4).unwrap()),
    };
    let bytes = sdes.try_to_bytes().unwrap();
    assert_eq!(SourceDescription::parse(&bytes).unwrap(), sdes);
    assert_eq!(sdes.try_to_bytes().unwrap(), bytes);

    let bye = Bye {
        sources: vec![1],
        reason: None,
        padding: Some(RtcpPadding::new(4).unwrap()),
    };
    let bytes = bye.try_to_bytes().unwrap();
    assert_eq!(Bye::parse(&bytes).unwrap(), bye);
    assert_eq!(bye.try_to_bytes().unwrap(), bytes);
}

/// RFC 3550 §6.6: the null fill after a reason is separate from the padding
/// the `P` bit announces, so a packet can carry both.
#[test]
fn bye_with_an_unaligned_reason_and_padding_round_trips() {
    #[rustfmt::skip]
    let bytes: [u8; 20] = [
        0b1010_0001, PT_BYE, 0x00, 0x04,
        0x11, 0x22, 0x33, 0x44,
        5, b'l', b'e', b'a',
        b'v', b'e', 0, 0,
        0, 0, 0, 4,
    ];
    let bye = Bye::parse(&bytes).unwrap();
    assert_eq!(bye.reason.as_deref(), Some("leave"));
    assert_eq!(bye.padding, Some(RtcpPadding::new(4).unwrap()));
    assert_eq!(bye.try_to_bytes().unwrap(), bytes);
}

/// A sender that fills the last word with padding alone stays readable.
#[test]
fn bye_whose_padding_follows_the_reason_at_once_round_trips() {
    #[rustfmt::skip]
    let bytes: [u8; 16] = [
        0b1010_0001, PT_BYE, 0x00, 0x03,
        0x11, 0x22, 0x33, 0x44,
        2, b'o', b'k', 0,
        0, 0, 0, 5,
    ];
    let bye = Bye::parse(&bytes).unwrap();
    assert_eq!(bye.reason.as_deref(), Some("ok"));
    assert_eq!(bye.try_to_bytes().unwrap(), bytes);
}

/// Audit #2742: a padded APP's trailing padding is carried separately from
/// `data`, so a parsed padded APP re-serializes instead of erroring on the
/// unaligned `data` (the padding fills the final word).
#[test]
fn padded_app_round_trips_byte_identical() {
    let bytes: [u8; 20] = [
        0b1010_0000,
        PT_APP,
        0x00,
        0x04,
        0x11,
        0x22,
        0x33,
        0x44,
        b'T',
        b'E',
        b'S',
        b'T',
        0xDE,
        0xAD,
        0xBE,
        0xEF,
        0x00,
        0x00,
        0x00,
        0x04,
    ];
    let app = App::parse(&bytes).unwrap();
    assert_eq!(app.data, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    assert_eq!(app.padding, Some(RtcpPadding::new(4).unwrap()));
    assert_eq!(app.try_to_bytes().unwrap(), bytes);
    assert_eq!(App::parse(&app.try_to_bytes().unwrap()).unwrap(), app);
}

/// A padded APP whose `data` plus padding does not fill a whole final word
/// is refused: padding is the packet's trailing region, never a separator.
#[test]
fn padded_app_unaligned_before_padding_is_rejected() {
    let app = App {
        subtype: 0,
        ssrc: Ssrc::new(1),
        name: *b"TEST",
        data: vec![1, 2, 3],
        padding: Some(RtcpPadding::new(4).unwrap()),
    };
    let mut buf = vec![0u8; app.serialized_len()];
    assert!(matches!(
        app.serialize_into(&mut buf),
        Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
            field: "app_data_len",
            ..
        }))
    ));
}

/// Audit #2742: a set `P` bit whose count byte exceeds the body is refused.
#[test]
fn padding_larger_than_body_is_rejected() {
    let bytes = [0b1010_0001, PT_BYE, 0x00, 0x01, 0, 0, 0, 4];
    assert!(
        Bye::parse(&bytes).is_err(),
        "a padding count larger than the BYE body must not parse"
    );
    assert!(RtcpPadding::new(0).is_err());
}

/// RFC 4585 §6.3.1.2: a PLI's length field is 2 and it has no feedback control
/// information (three 32-bit words: header and the two SSRCs).
fn pli_wire() -> [u8; 12] {
    #[rustfmt::skip]
    let bytes = [
        0x81, PT_PSFB, 0x00, 0x02,
        0x11, 0x22, 0x33, 0x44,
        0x55, 0x66, 0x77, 0x88,
    ];
    bytes
}

#[test]
fn a_picture_loss_indication_parses_and_serialises_byte_identically() {
    let wire = pli_wire();
    let pli = PictureLossIndication::parse(&wire).unwrap();
    assert_eq!(
        pli,
        PictureLossIndication::new(Ssrc::new(0x1122_3344), Ssrc::new(0x5566_7788))
    );
    assert_eq!(pli.padding, None);
    assert_eq!(pli.serialized_len(), wire.len());
    assert_eq!(pli.try_to_bytes().unwrap(), wire);
    assert_eq!(
        PictureLossIndication::parse(&pli.try_to_bytes().unwrap()).unwrap(),
        pli
    );
}

#[test]
fn a_picture_loss_indication_refuses_other_types_fmts_lengths_and_short_input() {
    let mut wire = pli_wire();
    wire[1] = PT_RTPFB;
    assert!(matches!(
        PictureLossIndication::parse(&wire),
        Err(Error::InvalidPacketType {
            expected: 206,
            got: 205,
            ..
        })
    ));
    let mut wire = pli_wire();
    wire[0] = 0x82;
    assert!(matches!(
        PictureLossIndication::parse(&wire),
        Err(Error::InvalidFmt {
            expected: 1,
            got: 2,
            ..
        })
    ));
    let mut wire = pli_wire().to_vec();
    wire[3] = 0x03;
    wire.extend_from_slice(&[0, 0, 0, 0]);
    assert!(matches!(
        PictureLossIndication::parse(&wire),
        Err(Error::InvalidValue(e)) if e.field == "pli_len"
    ));
    let mut wire = pli_wire();
    wire[3] = 0x01;
    assert!(matches!(
        PictureLossIndication::parse(&wire),
        Err(Error::InvalidValue(e)) if e.field == "pli_len"
    ));
    let whole = pli_wire();
    for n in 0..whole.len() {
        assert!(
            PictureLossIndication::parse(&whole[..n]).is_err(),
            "{n} bytes"
        );
    }
}

#[test]
fn a_padded_picture_loss_indication_keeps_its_padding_and_writes_three_words() {
    // Header plus two SSRCs plus a four-octet padding region, length field 3.
    #[rustfmt::skip]
    let wire: [u8; 16] = [
        0xA1, PT_PSFB, 0x00, 0x03,
        0x11, 0x22, 0x33, 0x44,
        0x55, 0x66, 0x77, 0x88,
        0x00, 0x00, 0x00, 0x04,
    ];
    let pli = PictureLossIndication::parse(&wire).unwrap();
    assert_eq!(pli.padding, Some(RtcpPadding::new(4).unwrap()));
    assert_eq!(pli.serialized_len(), 12);
    assert_eq!(pli.try_to_bytes().unwrap(), pli_wire());
}

#[test]
fn payload_feedback_parses_the_pli_and_keeps_other_psfb_opaque() {
    let parsed = PayloadFeedback::parse(&pli_wire()).unwrap();
    assert_eq!(parsed.name(), "PLI");
    assert!(matches!(
        parsed,
        PayloadFeedback::PictureLossIndication(PictureLossIndication { .. })
    ));
    assert_eq!(parsed.try_to_bytes().unwrap(), pli_wire());

    // A REMB-like PSFB, FMT 15, with an opaque body.
    let mut remb = vec![0x8F, PT_PSFB, 0x00, 0x04];
    remb.extend_from_slice(&[0, 0, 0, 1, 0x40, 0x7E, 0x52, 0x2F]);
    remb.extend_from_slice(b"REMB");
    remb.extend_from_slice(&[0x01, 0x07, 0x96, 0x38]);
    let other = PayloadFeedback::parse(&remb).unwrap();
    assert_eq!(other.name(), "PSFB");
    match &other {
        PayloadFeedback::Other(fb) => {
            assert_eq!((fb.fmt, fb.packet_type), (15, 206));
        }
        wrong => panic!("expected opaque PSFB, got {wrong:?}"),
    }
    assert_eq!(other.try_to_bytes().unwrap(), remb);

    // The transport-layer parser does not take a payload-specific packet.
    assert!(matches!(
        TransportFeedback::parse(&pli_wire()),
        Err(Error::InvalidPacketType {
            expected: 205,
            got: 206,
            ..
        })
    ));
    assert!(matches!(
        PayloadFeedback::parse(&[0x81, PT_RTPFB, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2, 0, 1, 0, 0]),
        Err(Error::InvalidPacketType {
            expected: 206,
            got: 205,
            ..
        })
    ));
}

#[test]
fn rtcp_packet_dispatches_a_pli_to_payload_feedback() {
    let packet = RtcpPacket::parse(&pli_wire()).unwrap();
    assert_eq!(packet.packet_type(), RtcpPacketType::PayloadFeedback);
    assert_eq!(packet.name(), "PSFB");
    assert!(matches!(
        packet,
        RtcpPacket::PayloadFeedback(PayloadFeedback::PictureLossIndication(_))
    ));
    assert_eq!(packet.try_to_bytes().unwrap(), pli_wire());

    let rr = ReceiverReport::new(Ssrc::new(1), Vec::new())
        .try_to_bytes()
        .unwrap();
    let compound_wire = [rr.as_slice(), pli_wire().as_slice()].concat();
    let compound = CompoundPacket::parse_strict(&compound_wire).unwrap();
    assert!(matches!(
        compound.packets[1],
        RtcpPacket::PayloadFeedback(PayloadFeedback::PictureLossIndication(_))
    ));
    assert_eq!(compound.try_to_bytes().unwrap(), compound_wire);
    assert_eq!(
        RtcpPacketType::from_pt(PT_PSFB),
        RtcpPacketType::PayloadFeedback
    );
    assert_eq!(RtcpPacketType::PayloadFeedback.pt(), PT_PSFB);
    assert_eq!(RtcpPacketType::PayloadFeedback.name(), "PSFB");
}

#[test]
fn a_malformed_pli_inside_a_compound_stays_opaque_and_reports_damage() {
    let rr = ReceiverReport::new(Ssrc::new(1), Vec::new())
        .try_to_bytes()
        .unwrap();
    let mut bad = pli_wire().to_vec();
    bad[3] = 0x03;
    bad.extend_from_slice(&[0, 0, 0, 0]);
    let wire = [rr.as_slice(), bad.as_slice()].concat();
    let parsed = CompoundPacket::parse_lenient(&wire).unwrap();
    assert!(matches!(
        parsed.compound.packets[1],
        RtcpPacket::Unknown {
            packet_type: PT_PSFB,
            count: 1,
            ..
        }
    ));
    assert_eq!(parsed.damage.len(), 1);
    assert_eq!(parsed.compound.try_to_bytes().unwrap(), wire);
    assert!(CompoundPacket::parse_strict(&wire).is_err());
}
