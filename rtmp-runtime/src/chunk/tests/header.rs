use super::*;

// ── u24 helper ───────────────────────────────────────────────────────

#[test]
fn u24_round_trip_zero() {
    let mut buf = [0xFFu8; U24_LEN];
    Writer::new(&mut buf).u24::<RtmpError>(0, "t").unwrap();
    assert_eq!(buf, [0, 0, 0]);
    assert_eq!(Reader::new(&buf).u24("t").unwrap(), 0);
}

#[test]
fn u24_round_trip_max() {
    let mut buf = [0u8; U24_LEN];
    Writer::new(&mut buf)
        .u24::<RtmpError>(0x00FF_FFFF, "t")
        .unwrap();
    assert_eq!(buf, [0xFF, 0xFF, 0xFF]);
    assert_eq!(Reader::new(&buf).u24("t").unwrap(), 0x00FF_FFFF);
}

/// #2269: a too-small output buffer is an output-buffer error, not a
/// parse-side input-truncation error.
#[test]
fn serialize_into_too_small_output_reports_output_buffer_error() {
    let basic = BasicHeader {
        fmt: Fmt::Type0,
        chunk_stream_id: ChunkStreamId::new(9),
    };
    let mut buf = [0u8; 0];
    assert!(matches!(
        basic.serialize_into(&mut buf),
        Err(RtmpError::OutputBufferTooSmall(_))
    ));

    let hdr = MessageHeader::Type0 {
        timestamp: Timestamp::from_millis(0),
        message_length: 16,
        message_type_id: MessageTypeId::Video,
        message_stream_id: MessageStreamId::new(1),
    };
    let mut buf = [0u8; TYPE0_LEN - 1];
    assert!(matches!(
        hdr.serialize_into(&mut buf),
        Err(RtmpError::OutputBufferTooSmall(_))
    ));

    let hdr = MessageHeader::Type1 {
        timestamp_delta: Duration::from_millis(0),
        message_length: 16,
        message_type_id: MessageTypeId::Video,
    };
    let mut buf = [0u8; TYPE1_LEN - 1];
    assert!(matches!(
        hdr.serialize_into(&mut buf),
        Err(RtmpError::OutputBufferTooSmall(_))
    ));

    let hdr = MessageHeader::Type2 {
        timestamp_delta: Duration::ZERO,
    };
    let mut buf = [0u8; TYPE2_LEN - 1];
    assert!(matches!(
        hdr.serialize_into(&mut buf),
        Err(RtmpError::OutputBufferTooSmall(_))
    ));
}

/// #1129: a `message_length` above 24 bits is an error, not masked.
#[test]
fn message_length_over_24_bits_is_rejected_not_masked() {
    let mut buf = [0u8; 16];
    for hdr in [
        MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0),
            message_length: 0x0100_0000,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
        },
        MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(0),
            message_length: 0x0100_0000,
            message_type_id: MessageTypeId::Video,
        },
    ] {
        assert!(matches!(
            hdr.serialize_into(&mut buf),
            Err(RtmpError::FieldOverflow(_))
        ));
    }
    let ok = MessageHeader::Type1 {
        timestamp_delta: Duration::from_millis(0),
        message_length: 0x00FF_FFFF,
        message_type_id: MessageTypeId::Video,
    };
    assert!(ok.serialize_into(&mut buf).is_ok());
}

#[test]
fn u24_round_trip_mid_value() {
    let mut buf = [0u8; U24_LEN];
    Writer::new(&mut buf)
        .u24::<RtmpError>(0x0012_3456, "t")
        .unwrap();
    assert_eq!(buf, [0x12, 0x34, 0x56]);
    assert_eq!(Reader::new(&buf).u24("t").unwrap(), 0x0012_3456);
}

// ── Fmt ──────────────────────────────────────────────────────────────

#[test]
fn fmt_from_bits_round_trip() {
    for (bits, fmt) in [
        (0u8, Fmt::Type0),
        (1, Fmt::Type1),
        (2, Fmt::Type2),
        (3, Fmt::Type3),
    ] {
        let parsed = Fmt::from_bits(bits).unwrap();
        assert_eq!(parsed, fmt);
        assert_eq!(parsed.to_bits(), bits);
    }
}

#[test]
fn fmt_from_bits_out_of_range_is_malformed() {
    assert!(matches!(
        Fmt::from_bits(4),
        Err(RtmpError::Malformed { .. })
    ));
}

#[test]
fn fmt_display_matches_name() {
    assert_eq!(Fmt::Type0.to_string(), "type 0");
    assert_eq!(Fmt::Type3.to_string(), "type 3");
}

// ── BasicHeader: 1-byte form ─────────────────────────────────────────

#[test]
fn basic_header_one_byte_form_round_trip_build_serialize_parse() {
    for csid in [BASIC_HEADER_1BYTE_MIN_CSID, 5, BASIC_HEADER_1BYTE_MAX_CSID] {
        let bh = BasicHeader {
            fmt: Fmt::Type1,
            chunk_stream_id: ChunkStreamId::new(csid),
        };
        let mut buf = [0u8; 1];
        let n = bh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 1, "csid {csid} must use the 1-byte form");
        let parsed = BasicHeader::parse(&buf).unwrap();
        assert_eq!(parsed, bh);
    }
}

#[test]
fn basic_header_one_byte_form_parse_serialize_byte_identical() {
    // fmt=1 (bits 01), csid=5: byte0 = 0b01_000101 = 0x45.
    let bytes = [0x45u8];
    let bh = BasicHeader::parse(&bytes).unwrap();
    assert_eq!(bh.fmt, Fmt::Type1);
    assert_eq!(bh.chunk_stream_id.get(), 5);
    let mut buf = [0u8; 1];
    bh.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes);
}

// ── BasicHeader: 2-byte form ─────────────────────────────────────────

#[test]
fn basic_header_two_byte_form_round_trip_boundaries() {
    for csid in [
        BASIC_HEADER_2BYTE_MIN_CSID,
        200,
        BASIC_HEADER_2BYTE_MAX_CSID,
    ] {
        let bh = BasicHeader {
            fmt: Fmt::Type2,
            chunk_stream_id: ChunkStreamId::new(csid),
        };
        let mut buf = [0u8; 2];
        let n = bh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 2, "csid {csid} must use the minimal 2-byte form");
        let parsed = BasicHeader::parse(&buf).unwrap();
        assert_eq!(parsed, bh);
    }
}

#[test]
fn basic_header_two_byte_form_parse_serialize_byte_identical() {
    // fmt=2 (bits 10), marker 0, csid-64 = 0 => csid 64.
    let bytes = [0b10_000000u8, 0x00];
    let bh = BasicHeader::parse(&bytes).unwrap();
    assert_eq!(bh.fmt, Fmt::Type2);
    assert_eq!(bh.chunk_stream_id.get(), 64);
    let mut buf = [0u8; 2];
    bh.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes);
}

// ── BasicHeader: 3-byte form ─────────────────────────────────────────

#[test]
fn basic_header_three_byte_form_round_trip_boundaries() {
    for csid in [
        BASIC_HEADER_3BYTE_MIN_CSID,
        40000,
        BASIC_HEADER_3BYTE_MAX_CSID,
    ] {
        let bh = BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(csid),
        };
        let mut buf = [0u8; 3];
        let n = bh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 3, "csid {csid} must use the 3-byte form");
        let parsed = BasicHeader::parse(&buf).unwrap();
        assert_eq!(parsed, bh);
    }
}

#[test]
fn basic_header_three_byte_form_parse_serialize_byte_identical() {
    // fmt=0, marker 1, csid-64 = 0xFFFF (LE: byte1=0xFF, byte2=0xFF) => csid 65599.
    let bytes = [0b00_000001u8, 0xFF, 0xFF];
    let bh = BasicHeader::parse(&bytes).unwrap();
    assert_eq!(bh.fmt, Fmt::Type0);
    assert_eq!(bh.chunk_stream_id.get(), BASIC_HEADER_3BYTE_MAX_CSID);
    let mut buf = [0u8; 3];
    bh.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes);
}

#[test]
fn basic_header_2byte_and_3byte_csid_are_little_endian() {
    // csid = 64 + 0x0102 = 0x0142 = 322. 3-byte form: byte1=low=0x02, byte2=high=0x01.
    let bh = BasicHeader {
        fmt: Fmt::Type0,
        chunk_stream_id: ChunkStreamId::new(64 + 0x0102),
    };
    let mut buf = [0u8; 3];
    bh.serialize_into(&mut buf).unwrap();
    assert_eq!(buf[1], 0x02, "low byte of csid-64 must come first");
    assert_eq!(buf[2], 0x01, "high byte of csid-64 must come second");
    assert_eq!(BasicHeader::parse(&buf).unwrap(), bh);
}

// ── BasicHeader: errors ──────────────────────────────────────────────

#[test]
fn basic_header_csid_zero_is_malformed_on_serialize() {
    let bh = BasicHeader {
        fmt: Fmt::Type0,
        chunk_stream_id: ChunkStreamId::new(0),
    };
    let mut buf = [0u8; 3];
    assert!(matches!(
        bh.serialize_into(&mut buf),
        Err(RtmpError::Malformed { .. })
    ));
}

#[test]
fn basic_header_csid_one_is_malformed_on_serialize() {
    let bh = BasicHeader {
        fmt: Fmt::Type0,
        chunk_stream_id: ChunkStreamId::new(1),
    };
    let mut buf = [0u8; 3];
    assert!(matches!(
        bh.serialize_into(&mut buf),
        Err(RtmpError::Malformed { .. })
    ));
}

#[test]
fn basic_header_csid_above_max_is_malformed_on_serialize() {
    let bh = BasicHeader {
        fmt: Fmt::Type0,
        chunk_stream_id: ChunkStreamId::new(BASIC_HEADER_3BYTE_MAX_CSID + 1),
    };
    let mut buf = [0u8; 3];
    assert!(matches!(
        bh.serialize_into(&mut buf),
        Err(RtmpError::Malformed { .. })
    ));
}

#[test]
fn basic_header_empty_input_is_buffer_too_short() {
    assert!(matches!(
        BasicHeader::parse(&[]),
        Err(RtmpError::BufferTooShort(BufferTooShort {
            need: 1,
            have: 0,
            ..
        }))
    ));
}

#[test]
fn basic_header_truncated_two_byte_form_is_buffer_too_short() {
    let bytes = [0b00_000000u8]; // marker=0 (2-byte form) but only 1 byte given.
    assert!(matches!(
        BasicHeader::parse(&bytes),
        Err(RtmpError::BufferTooShort(BufferTooShort {
            need: 2,
            have: 1,
            ..
        }))
    ));
}

#[test]
fn basic_header_truncated_three_byte_form_is_buffer_too_short() {
    let bytes = [0b00_000001u8, 0xAB]; // marker=1 (3-byte form) but only 2 bytes given.
    assert!(matches!(
        BasicHeader::parse(&bytes),
        Err(RtmpError::BufferTooShort(BufferTooShort {
            need: 3,
            have: 2,
            ..
        }))
    ));
}

// ── MessageHeader: Type 0 ────────────────────────────────────────────

#[test]
fn type0_round_trip_build_serialize_parse_no_extended() {
    let mh = MessageHeader::Type0 {
        timestamp: Timestamp::from_millis(0x0011_2233),
        message_length: 0x0004_5566,
        message_type_id: MessageTypeId::Video,
        message_stream_id: MessageStreamId::new(0xAABB_CCDD),
    };
    let mut buf = [0u8; TYPE0_LEN];
    let n = mh.serialize_into(&mut buf).unwrap();
    assert_eq!(n, TYPE0_LEN);
    let (parsed, consumed) = MessageHeader::parse(Fmt::Type0, &buf).unwrap();
    assert_eq!(consumed, TYPE0_LEN);
    assert_eq!(parsed, mh);
}

#[test]
fn type0_parse_serialize_byte_identical_no_extended_and_le_stream_id() {
    // timestamp = 0x001122 (< marker, no extension).
    // message_length = 0x334455.
    // message_type_id = 0x09.
    // message_stream_id = 0xAABBCCDD, wire LE => DD CC BB AA.
    let bytes: [u8; TYPE0_LEN] = [
        0x00, 0x11, 0x22, // timestamp
        0x33, 0x44, 0x55, // message_length
        0x09, // message_type_id
        0xDD, 0xCC, 0xBB, 0xAA, // message_stream_id, little-endian
    ];
    let (mh, consumed) = MessageHeader::parse(Fmt::Type0, &bytes).unwrap();
    assert_eq!(consumed, TYPE0_LEN);
    assert_eq!(
        mh,
        MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0x0000_1122),
            message_length: 0x0033_4455,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(0xAABB_CCDD),
        }
    );
    let mut buf = [0u8; TYPE0_LEN];
    mh.serialize_into(&mut buf).unwrap();
    assert_eq!(
        buf, bytes,
        "byte-identical round trip, LE stream id included"
    );
}

#[test]
fn type0_extended_timestamp_parse_serialize_byte_identical() {
    // 24-bit timestamp field = sentinel 0xFFFFFF => extended 4-byte BE
    // timestamp follows, value 0x01020304 (chosen so BE != LE, catching
    // an endianness bug in the extended field).
    let bytes: [u8; TYPE0_LEN + 4] = [
        0xFF, 0xFF, 0xFF, // timestamp sentinel
        0x00, 0x00, 0x10, // message_length
        0x08, // message_type_id
        0x01, 0x00, 0x00, 0x00, // message_stream_id = 1, LE
        0x01, 0x02, 0x03, 0x04, // extended timestamp, big-endian
    ];
    let (mh, consumed) = MessageHeader::parse(Fmt::Type0, &bytes).unwrap();
    assert_eq!(consumed, TYPE0_LEN + 4);
    assert_eq!(
        mh,
        MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0x0102_0304),
            message_length: 0x0000_0010,
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(1),
        }
    );
    let mut buf = [0u8; TYPE0_LEN + 4];
    let n = mh.serialize_into(&mut buf).unwrap();
    assert_eq!(n, TYPE0_LEN + 4);
    assert_eq!(
        buf, bytes,
        "extended timestamp path must round-trip byte-identically"
    );
}

#[test]
fn type0_timestamp_exactly_at_marker_boundary_uses_extended_path() {
    // timestamp == EXTENDED_TIMESTAMP_MARKER exactly: per spec this MUST
    // still go through the extended-timestamp path (">=", not ">").
    let mh = MessageHeader::Type0 {
        timestamp: Timestamp::from_millis(EXTENDED_TIMESTAMP_MARKER),
        message_length: 10,
        message_type_id: MessageTypeId::SetChunkSize,
        message_stream_id: MessageStreamId::new(0),
    };
    assert_eq!(mh.serialized_len(), TYPE0_LEN + 4);
    let mut buf = [0u8; TYPE0_LEN + 4];
    let n = mh.serialize_into(&mut buf).unwrap();
    assert_eq!(n, TYPE0_LEN + 4);
    assert_eq!(
        &buf[0..3],
        [0xFF, 0xFF, 0xFF],
        "24-bit field must be the sentinel"
    );
    assert_eq!(
        &buf[11..15],
        &EXTENDED_TIMESTAMP_MARKER.to_be_bytes()[..],
        "extended field carries the real value"
    );
    let (parsed, consumed) = MessageHeader::parse(Fmt::Type0, &buf).unwrap();
    assert_eq!(consumed, TYPE0_LEN + 4);
    assert_eq!(parsed, mh);
}

// ── MessageHeader: Type 1 ────────────────────────────────────────────

#[test]
fn type1_round_trip_build_serialize_parse_no_extended() {
    let mh = MessageHeader::Type1 {
        timestamp_delta: Duration::from_millis(20),
        message_length: 32,
        message_type_id: MessageTypeId::Audio,
    };
    let mut buf = [0u8; TYPE1_LEN];
    let n = mh.serialize_into(&mut buf).unwrap();
    assert_eq!(n, TYPE1_LEN);
    let (parsed, consumed) = MessageHeader::parse(Fmt::Type1, &buf).unwrap();
    assert_eq!(consumed, TYPE1_LEN);
    assert_eq!(parsed, mh);
}

#[test]
fn type1_extended_timestamp_parse_serialize_byte_identical() {
    let bytes: [u8; TYPE1_LEN + 4] = [
        0xFF, 0xFF, 0xFF, // timestamp_delta sentinel
        0x00, 0x00, 0x20, // message_length
        0x09, // message_type_id
        0x0A, 0x0B, 0x0C, 0x0D, // extended timestamp delta, big-endian
    ];
    let (mh, consumed) = MessageHeader::parse(Fmt::Type1, &bytes).unwrap();
    assert_eq!(consumed, TYPE1_LEN + 4);
    assert_eq!(
        mh,
        MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(0x0A0B_0C0D),
            message_length: 0x0000_0020,
            message_type_id: MessageTypeId::Video,
        }
    );
    let mut buf = [0u8; TYPE1_LEN + 4];
    mh.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes);
}

// ── MessageHeader: Type 2 ────────────────────────────────────────────

#[test]
fn type2_round_trip_build_serialize_parse_no_extended() {
    let mh = MessageHeader::Type2 {
        timestamp_delta: Duration::from_millis(20),
    };
    let mut buf = [0u8; TYPE2_LEN];
    let n = mh.serialize_into(&mut buf).unwrap();
    assert_eq!(n, TYPE2_LEN);
    let (parsed, consumed) = MessageHeader::parse(Fmt::Type2, &buf).unwrap();
    assert_eq!(consumed, TYPE2_LEN);
    assert_eq!(parsed, mh);
}

#[test]
fn type2_extended_timestamp_parse_serialize_byte_identical() {
    let bytes: [u8; TYPE2_LEN + 4] = [
        0xFF, 0xFF, 0xFF, // timestamp_delta sentinel
        0x11, 0x22, 0x33, 0x44, // extended timestamp delta, big-endian
    ];
    let (mh, consumed) = MessageHeader::parse(Fmt::Type2, &bytes).unwrap();
    assert_eq!(consumed, TYPE2_LEN + 4);
    assert_eq!(
        mh,
        MessageHeader::Type2 {
            timestamp_delta: Duration::from_millis(0x1122_3344),
        }
    );
    let mut buf = [0u8; TYPE2_LEN + 4];
    mh.serialize_into(&mut buf).unwrap();
    assert_eq!(buf, bytes);
}

// ── MessageHeader: Type 3 ────────────────────────────────────────────

#[test]
fn type3_round_trip_is_zero_bytes() {
    let mh = MessageHeader::Type3;
    assert_eq!(mh.serialized_len(), 0);
    let mut buf: [u8; 0] = [];
    let n = mh.serialize_into(&mut buf).unwrap();
    assert_eq!(n, 0);
    let (parsed, consumed) = MessageHeader::parse(Fmt::Type3, &[]).unwrap();
    assert_eq!(consumed, 0);
    assert_eq!(parsed, MessageHeader::Type3);
}

// ── MessageHeader: errors ────────────────────────────────────────────

#[test]
fn type0_truncated_input_is_buffer_too_short() {
    let bytes = [0u8; TYPE0_LEN - 1];
    assert!(matches!(
        MessageHeader::parse(Fmt::Type0, &bytes),
        Err(RtmpError::BufferTooShort(BufferTooShort {
            need: TYPE0_LEN,
            ..
        }))
    ));
}

#[test]
fn type0_extended_marker_but_truncated_extended_field_is_buffer_too_short() {
    let mut bytes = [0u8; TYPE0_LEN + 2]; // only 2 of the 4 extended bytes.
    bytes[0] = 0xFF;
    bytes[1] = 0xFF;
    bytes[2] = 0xFF;
    assert!(matches!(
        MessageHeader::parse(Fmt::Type0, &bytes),
        Err(RtmpError::BufferTooShort(BufferTooShort {
            need,
            ..
        })) if need == TYPE0_LEN + 4
    ));
}

// ── Mutation-check sentinels ─────────────────────────────────────────
// These pin exact wire-byte expectations (not just self-round-trip),
// so a serializer that silently drops the extended-timestamp tail, or
// mis-orders the little-endian message_stream_id, fails a test above:
// `type0_parse_serialize_byte_identical_no_extended_and_le_stream_id`
// hand-builds its expected bytes with the stream id reversed from host
// order, and `type0_extended_timestamp_parse_serialize_byte_identical`
// hand-builds a 15-byte fixture whose length alone (`TYPE0_LEN + 4`)
// fails if the extended tail is ever omitted.

#[test]
fn message_stream_id_le_differs_from_be_for_asymmetric_value() {
    // Sanity check that our fixture value's LE and BE encodings differ,
    // so the byte-identical test above truly exercises endianness (a
    // palindromic value like 0x01010101 would pass either order).
    let v: u32 = 0xAABB_CCDD;
    assert_ne!(v.to_le_bytes(), v.to_be_bytes());
}
