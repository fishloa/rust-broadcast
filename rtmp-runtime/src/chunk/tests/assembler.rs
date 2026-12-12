use super::*;

#[test]
fn writer_assembler_round_trip_small_message_single_chunk() {
    let original = msg(4, 1000, MessageTypeId::Video, 1, vec![0xAB; 50]);
    let mut writer = ChunkWriter::new();
    let bytes = writer.write(&original).unwrap();

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out = assembler.push(&bytes).unwrap();
    assert_eq!(out.len(), 1, "one message must come back out");
    assert_eq!(out[0], original);
}

#[test]
fn writer_assembler_round_trip_message_larger_than_chunk_size() {
    // 300-byte payload at the default 128-byte chunk size => 3 chunks
    // (128 + 128 + 44): Type 0 first chunk, two Type 3 continuations.
    let original = msg(
        6,
        5000,
        MessageTypeId::Video,
        42,
        (0u8..=255).cycle().take(300).collect(),
    );
    let mut writer = ChunkWriter::new();
    let bytes = writer.write(&original).unwrap();

    // Sanity: verify the byte stream really contains 3 chunks (1 basic
    // header for csid 6 is 1 byte; Type 0 header is TYPE0_LEN; then 128
    // payload bytes; then two Type 3 (1-byte basic header, 0-byte
    // message header) + payload chunks of 128 and 44).
    let expected_len = 1 + TYPE0_LEN + 128 + (1 + 128) + (1 + 44);
    assert_eq!(bytes.len(), expected_len);

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out = assembler.push(&bytes).unwrap();
    assert_eq!(
        out.len(),
        1,
        "the 3 chunks must reassemble into ONE message"
    );
    assert_eq!(out[0], original);
    assert_eq!(out[0].payload.len(), 300);
}

#[test]
fn assembler_multi_chunk_payload_reassembled_in_order() {
    // Hand-built stream: Type 0 header (csid 3, len 10, type 8, stream
    // 0, timestamp 0) with 4 payload bytes, chunk size forced to 4, then
    // two Type 3 continuations of 4 and 2 bytes — assert the payload
    // comes back concatenated in the right order, not reordered.
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    assembler.set_chunk_size(ChunkSize::new(4).expect("a valid chunk size"));

    let bh0 = BasicHeader {
        fmt: Fmt::Type0,
        chunk_stream_id: ChunkStreamId::new(9),
    };
    let mh0 = MessageHeader::Type0 {
        timestamp: Timestamp::from_millis(0),
        message_length: 10,
        message_type_id: MessageTypeId::Audio,
        message_stream_id: MessageStreamId::new(0),
    };
    let mut input = Vec::new();
    write_serialized_ok(&mut input, &bh0);
    write_serialized_ok(&mut input, &mh0);
    input.extend_from_slice(&[1, 2, 3, 4]);

    let bh3 = BasicHeader {
        fmt: Fmt::Type3,
        chunk_stream_id: ChunkStreamId::new(9),
    };
    write_serialized_ok(&mut input, &bh3);
    input.extend_from_slice(&[5, 6, 7, 8]);
    write_serialized_ok(&mut input, &bh3);
    input.extend_from_slice(&[9, 10]);

    let out = assembler.push(&input).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].payload, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
}

#[test]
fn assembler_header_inheritance_type0_type1_type2_type3() {
    // fmt0 (ts=1000, len=5, type=8, stream=7) -> fmt1 (delta=20) ->
    // fmt2 (delta=30) -> fmt3 (inherits fmt2's delta=30). Each chunk's
    // message completes in one go (message_length == chunk_size == 5)
    // so every header starts a fresh message on this csid.
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    assembler.set_chunk_size(ChunkSize::new(5).expect("a valid chunk size"));
    let csid = 5;

    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(1000),
            message_length: 5,
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(7),
        },
    );
    input.extend_from_slice(&[0; 5]);

    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type1,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(20),
            message_length: 5,
            message_type_id: MessageTypeId::Audio,
        },
    );
    input.extend_from_slice(&[1; 5]);

    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type2,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type2 {
            timestamp_delta: Duration::from_millis(30),
        },
    );
    input.extend_from_slice(&[2; 5]);

    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    input.extend_from_slice(&[3; 5]);

    let out = assembler.push(&input).unwrap();
    assert_eq!(out.len(), 4);

    assert_eq!(out[0].timestamp.millis(), 1000);
    assert_eq!(out[0].message_stream_id.get(), 7);
    assert_eq!(out[0].message_type_id, MessageTypeId::Audio);
    assert_eq!(out[0].payload, vec![0; 5]);

    assert_eq!(out[1].timestamp.millis(), 1020, "fmt1: 1000 + delta 20");
    assert_eq!(out[1].message_stream_id.get(), 7, "fmt1 inherits stream id");
    assert_eq!(out[1].message_type_id, MessageTypeId::Audio);
    assert_eq!(out[1].payload, vec![1; 5]);

    assert_eq!(out[2].timestamp.millis(), 1050, "fmt2: 1020 + delta 30");
    assert_eq!(out[2].message_stream_id.get(), 7, "fmt2 inherits stream id");
    assert_eq!(
        out[2].message_type_id,
        MessageTypeId::Audio,
        "fmt2 inherits type id"
    );
    assert_eq!(out[2].payload, vec![2; 5], "fmt2 inherits message length");

    assert_eq!(
        out[3].timestamp.millis(),
        1080,
        "fmt3 (new message) inherits fmt2's delta 30: 1050 + 30"
    );
    assert_eq!(out[3].message_stream_id.get(), 7, "fmt3 inherits stream id");
    assert_eq!(
        out[3].message_type_id,
        MessageTypeId::Audio,
        "fmt3 inherits type id"
    );
    assert_eq!(out[3].payload, vec![3; 5], "fmt3 inherits message length");
}

#[test]
fn assembler_mid_stream_set_chunk_size_changes_split_boundary() {
    // First message at chunk_size 128 (default): a 10-byte message on
    // csid 7 fits in one chunk. Then shrink chunk_size to 4 and send a
    // second 10-byte message on the same csid (fresh Type 0): it must
    // now arrive in 3 physical chunks (4 + 4 + 2), and pushing only the
    // first two must NOT complete the message yet.
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let csid = 7;

    let first = msg(csid, 100, MessageTypeId::Audio, 1, vec![0xAA; 10]);
    let mut writer = ChunkWriter::new();
    let first_bytes = writer.write(&first).unwrap();
    let out = assembler.push(&first_bytes).unwrap();
    assert_eq!(out, vec![first]);

    assembler.set_chunk_size(ChunkSize::new(4).expect("a valid chunk size"));
    let bh0 = BasicHeader {
        fmt: Fmt::Type0,
        chunk_stream_id: ChunkStreamId::new(csid),
    };
    let mh0 = MessageHeader::Type0 {
        timestamp: Timestamp::from_millis(200),
        message_length: 10,
        message_type_id: MessageTypeId::Audio,
        message_stream_id: MessageStreamId::new(1),
    };
    let mut chunk1 = Vec::new();
    write_serialized_ok(&mut chunk1, &bh0);
    write_serialized_ok(&mut chunk1, &mh0);
    chunk1.extend_from_slice(&[1, 2, 3, 4]);
    let out = assembler.push(&chunk1).unwrap();
    assert!(
        out.is_empty(),
        "only 4 of 10 payload bytes arrived, message must not complete yet"
    );

    let bh3 = BasicHeader {
        fmt: Fmt::Type3,
        chunk_stream_id: ChunkStreamId::new(csid),
    };
    let mut chunk2 = Vec::new();
    write_serialized_ok(&mut chunk2, &bh3);
    chunk2.extend_from_slice(&[5, 6, 7, 8]);
    let out = assembler.push(&chunk2).unwrap();
    assert!(out.is_empty(), "8 of 10 payload bytes, still incomplete");

    let mut chunk3 = Vec::new();
    write_serialized_ok(&mut chunk3, &bh3);
    chunk3.extend_from_slice(&[9, 10]);
    let out = assembler.push(&chunk3).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].payload, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
}

#[test]
fn writer_assembler_round_trip_extended_timestamp_split_across_chunks() {
    // timestamp >= EXTENDED_TIMESTAMP_MARKER forces the Type 0 header
    // (and every Type 3 continuation) to carry the 4-byte Extended
    // Timestamp (§3.1.3) — payload longer than chunk_size so at least
    // one Type 3 continuation chunk exercises the "fmt3 also carries
    // extended timestamp" edge.
    let original = msg(
        8,
        EXTENDED_TIMESTAMP_MARKER + 12345,
        MessageTypeId::Video,
        2,
        vec![0x7E; 300],
    );
    let mut writer = ChunkWriter::new();
    let bytes = writer.write(&original).unwrap();

    // Sanity: the first chunk's basic header + Type0 header must be
    // TYPE0_LEN + 4 (extended) bytes, and each Type 3 continuation
    // basic header must be immediately followed by 4 extended bytes
    // before its payload slice.
    let bh_len = 1; // csid 8 fits the 1-byte basic header form.
    let first_header_len = bh_len + TYPE0_LEN + EXTENDED_TIMESTAMP_LEN;
    assert_eq!(&bytes[bh_len..bh_len + 3], [0xFF, 0xFF, 0xFF]);
    let ext_offset = bh_len + TYPE0_LEN;
    assert_eq!(
        &bytes[ext_offset..ext_offset + 4],
        &original.timestamp.millis().to_be_bytes()
    );
    let first_payload_take = 128usize;
    let second_chunk_start = first_header_len + first_payload_take;
    // second chunk: 1-byte Type 3 basic header + 4-byte extended ts.
    assert_eq!(bytes[second_chunk_start] >> 6, Fmt::Type3.to_bits());
    let second_ext_offset = second_chunk_start + 1;
    assert_eq!(
        &bytes[second_ext_offset..second_ext_offset + 4],
        &original.timestamp.millis().to_be_bytes(),
        "fmt3 continuation must carry the same extended timestamp"
    );

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out = assembler.push(&bytes).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0], original);
    assert_eq!(out[0].timestamp.millis(), EXTENDED_TIMESTAMP_MARKER + 12345);
}

#[test]
fn assembler_partial_feed_split_mid_header_no_drop_or_duplicate() {
    let original = msg(9, 42, MessageTypeId::Audio, 3, vec![0x11; 200]);
    let mut writer = ChunkWriter::new();
    let bytes = writer.write(&original).unwrap();

    // Split at an arbitrary offset that lands inside the Type 0 header
    // (byte 3 of 11), well before any payload.
    let split_at = 4;
    assert!(split_at < 1 + TYPE0_LEN);

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out1 = assembler.push(&bytes[..split_at]).unwrap();
    assert!(out1.is_empty(), "partial header must not error or complete");
    let out2 = assembler.push(&bytes[split_at..]).unwrap();
    assert_eq!(out2.len(), 1, "message must complete exactly once");
    assert_eq!(out2[0], original);
}

#[test]
fn assembler_partial_feed_split_mid_payload_no_drop_or_duplicate() {
    let original = msg(10, 42, MessageTypeId::Audio, 3, vec![0x22; 300]);
    let mut writer = ChunkWriter::new();
    let bytes = writer.write(&original).unwrap();

    // Split partway through the first (128-byte) payload chunk.
    let split_at = 1 + TYPE0_LEN + 60;
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out1 = assembler.push(&bytes[..split_at]).unwrap();
    assert!(out1.is_empty());
    let out2 = assembler.push(&bytes[split_at..]).unwrap();
    assert_eq!(out2.len(), 1);
    assert_eq!(out2[0], original);
}

/// RTMP-W2 (#1108): `Abort` on a csid with an in-progress message must
/// discard it, so the next Type 0 message on that csid parses cleanly
/// instead of the following chunk being read as a continuation of the
/// aborted (never-completed) payload.
#[test]
fn abort_discards_in_progress_message_on_csid() {
    let aborted = msg(12, 1, MessageTypeId::Audio, 3, vec![0xAA; 300]); // spans 3 chunks at default 128
    let mut writer = ChunkWriter::new();
    let aborted_bytes = writer.write(&aborted).unwrap();

    // Feed only the first chunk (Type 0 header + 128 bytes) — the
    // message is left in-progress on csid 12.
    let split_at = 1 + TYPE0_LEN + 128;
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out = assembler.push(&aborted_bytes[..split_at]).unwrap();
    assert!(out.is_empty(), "message must still be in progress");

    assembler.abort(ChunkStreamId::new(12));

    // A brand-new, independent Type 0 message on the SAME csid must
    // now parse as itself.
    let fresh = msg(12, 2, MessageTypeId::Audio, 3, vec![0xBB; 50]);
    let fresh_bytes = writer.write(&fresh).unwrap();
    let out2 = assembler.push(&fresh_bytes).unwrap();
    assert_eq!(out2.len(), 1);
    assert_eq!(out2[0], fresh);
}

/// RTMP-W2 (#1108): the precise corruption mechanism the finding
/// describes — after `Abort`, a Type 3 chunk that the SENDER means as
/// the start of a fresh message (inheriting the prior Type 0 header,
/// same `message_length`) must NOT be read as a continuation of the
/// aborted payload. Pre-fix, `in_progress` stayed `true` after Abort,
/// so this Type 3 chunk's bytes were appended onto the old (partial,
/// stale) payload instead of starting a clean new accumulation.
#[test]
fn abort_makes_next_type3_chunk_start_fresh_not_continue() {
    let aborted = msg(12, 1, MessageTypeId::Audio, 3, vec![0xAA; 300]); // message_length=300, no extended ts
    let mut writer = ChunkWriter::new();
    let aborted_bytes = writer.write(&aborted).unwrap();

    let split_at = 1 + TYPE0_LEN + 128;
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out = assembler.push(&aborted_bytes[..split_at]).unwrap();
    assert!(out.is_empty());

    assembler.abort(ChunkStreamId::new(12));

    // Bare Type 3 chunks (fmt=3, csid=12 -> (3<<6)|12 = 0xCC), a
    // DIFFERENT fill value, completing a fresh 300-byte message that
    // inherits message_length/type/stream_id from the last Type 0
    // header on this csid (§3.1.2) — 128 + 128 + 44 = 300.
    let mut rest = Vec::new();
    for chunk_len in [128, 128, 44] {
        rest.push(0xCC);
        rest.extend(core::iter::repeat_n(0xEEu8, chunk_len));
    }
    let completed = assembler.push(&rest).unwrap();
    assert_eq!(
        completed.len(),
        1,
        "the 300-byte message must complete exactly once"
    );
    assert_eq!(
        completed[0].payload,
        vec![0xEE; 300],
        "must be entirely the fresh fill value, with none of the aborted 0xAA bytes leaked in"
    );
}

/// RTMP-W3 (#1108): a Type 1 chunk header arriving mid-message (the
/// csid already has an in-progress, incomplete message) abandons the
/// in-flight bytes — the interrupted message can never complete — and
/// says so, rather than silently resetting the csid's state.
#[test]
fn type1_header_mid_message_is_rejected() {
    let in_progress = msg(12, 1, MessageTypeId::Audio, 3, vec![0xAA; 300]); // 3 chunks at default 128
    let mut writer = ChunkWriter::new();
    let bytes = writer.write(&in_progress).unwrap();

    // Feed only the first chunk — csid 12 is left in-progress.
    let split_at = 1 + TYPE0_LEN + 128;
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out = assembler.push(&bytes[..split_at]).unwrap();
    assert!(out.is_empty());

    // A hand-built Type 1 chunk header on the SAME csid (fmt=1, csid=12
    // fits the 1-byte basic header form: (1 << 6) | 12 = 0x4C).
    let type1_chunk = [
        0x4C, // basic header: fmt=1, csid=12
        0x00, 0x00, 0x05, // timestamp_delta = 5
        0x00, 0x00, 0x32, // message_length = 50
        0x08, // message_type_id
    ];
    let out = assembler
        .push(&type1_chunk)
        .expect("a header mid-message must not end the session");
    assert!(out.is_empty(), "the interrupted message is not delivered");
    let reports = assembler.take_damage();
    assert_eq!(reports.len(), 1, "the interrupted message is reported");
    assert_eq!(
        reports[0].kind(),
        broadcast_core::damage::DamageKind::MediaUnitDropped
    );
    assert_eq!(
        assembler.in_progress_bytes, 50,
        "the interrupted message's reservation is freed and the new \
             50-byte message takes one"
    );
}

#[test]
fn assembler_partial_feed_byte_at_a_time_never_drops_or_duplicates() {
    let original = msg(11, 7, MessageTypeId::Video, 4, vec![0x33; 260]);
    let mut writer = ChunkWriter::new();
    let bytes = writer.write(&original).unwrap();

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut collected = Vec::new();
    for b in &bytes {
        collected.extend(assembler.push(core::slice::from_ref(b)).unwrap());
    }
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0], original);
}

#[test]
fn assembler_type1_on_unseen_csid_is_malformed() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type1,
            chunk_stream_id: ChunkStreamId::new(9),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(5),
            message_length: 3,
            message_type_id: MessageTypeId::SetChunkSize,
        },
    );
    input.extend_from_slice(&[0, 0, 0]);
    assert!(matches!(
        assembler.push(&input),
        Err(RtmpError::ChunkStreamState {
            chunk_stream_id: 9,
            ..
        })
    ));
}

#[test]
fn assembler_type3_on_unseen_csid_is_malformed() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(9),
        },
    );
    assert!(matches!(
        assembler.push(&input),
        Err(RtmpError::ChunkStreamState {
            chunk_stream_id: 9,
            ..
        })
    ));
}

#[test]
fn assembler_truncated_input_never_panics_across_many_split_points() {
    let original = msg(12, 99, MessageTypeId::Audio, 5, vec![0x44; 400]);
    let mut writer = ChunkWriter::new();
    let bytes = writer.write(&original).unwrap();

    // Feed every possible byte-prefix of the stream to a fresh
    // assembler each time: none may panic, and any that do parse fully
    // must reproduce the original message exactly.
    for split in 0..=bytes.len() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let first = assembler.push(&bytes[..split]);
        let Ok(first_msgs) = first else {
            continue;
        };
        let second = assembler.push(&bytes[split..]).unwrap();
        let mut all = first_msgs;
        all.extend(second);
        assert_eq!(all, vec![original.clone()]);
    }
}

#[test]
fn writer_default_chunk_size_matches_assembler_default() {
    assert_eq!(ChunkWriter::new().chunk_size, DEFAULT_CHUNK_SIZE);
    assert_eq!(
        ChunkAssembler::new(TEST_CHUNK_LIMITS).chunk_size,
        DEFAULT_CHUNK_SIZE
    );
}

#[test]
fn assembler_type3_immediately_after_type0_uses_type0_timestamp_as_implied_delta() {
    // §3.1.2: a Type 3 chunk that starts a NEW message immediately after
    // a Type 0 (nothing intervening) has an implied `timestamp_delta`
    // equal to that Type 0's own absolute timestamp — NOT 0. Every other
    // existing test intervenes a Type 1/2 before the fmt3, so this is
    // the only test that reaches this resolution path directly (bites a
    // mutation of `timestamp_delta: timestamp` -> `timestamp_delta: 0`
    // in the Type 0 arm).
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let csid = 40;

    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(1000),
            message_length: 5,
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(2),
        },
    );
    input.extend_from_slice(&[1, 2, 3, 4, 5]);

    // Immediately (same csid, nothing between) a fmt3 chunk starting a
    // new message, inheriting message_length 5 from the Type 0 above.
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    input.extend_from_slice(&[9, 9, 9, 9, 9]);

    let out = assembler.push(&input).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].timestamp.millis(), 1000);
    assert_eq!(
        out[1].timestamp.millis(),
        2000,
        "fmt3 immediately after fmt0 implies delta == the fmt0's own timestamp (1000), not 0: 1000 + 1000"
    );
}

fn push_chunk(
    assembler: &mut ChunkAssembler,
    csid: u32,
    fmt: Fmt,
    header: Option<MessageHeader>,
    extended: Option<u32>,
    payload: &[u8],
) -> Vec<Message> {
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    if let Some(header) = header {
        write_serialized_ok(&mut input, &header);
    }
    if let Some(extended) = extended {
        input.extend_from_slice(&extended.to_be_bytes());
    }
    input.extend_from_slice(payload);
    assembler.push(&input).unwrap()
}

fn type1(delta: u32, len: u32) -> MessageHeader {
    MessageHeader::Type1 {
        timestamp_delta: Duration::from_millis(u64::from(delta)),
        message_length: len,
        message_type_id: MessageTypeId::Audio,
    }
}

fn type0(timestamp: u32, len: u32) -> MessageHeader {
    MessageHeader::Type0 {
        timestamp: Timestamp::from_millis(timestamp),
        message_length: len,
        message_type_id: MessageTypeId::Audio,
        message_stream_id: MessageStreamId::new(1),
    }
}

#[test]
fn a_type_1_delta_across_the_32_bit_wrap_wraps_the_timestamp() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let first = push_chunk(
        &mut assembler,
        4,
        Fmt::Type0,
        Some(type0(0xFFFF_FF00, 2)),
        None,
        &[1, 2],
    );
    assert_eq!(first[0].timestamp.millis(), 0xFFFF_FF00);
    let second = push_chunk(
        &mut assembler,
        4,
        Fmt::Type1,
        Some(type1(0x200, 2)),
        None,
        &[3, 4],
    );
    assert_eq!(second[0].timestamp.millis(), 0x100);
}

#[test]
fn a_type_2_extended_delta_across_the_32_bit_wrap_wraps_the_timestamp() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    push_chunk(
        &mut assembler,
        4,
        Fmt::Type0,
        Some(type0(0xFFFF_FFF0, 2)),
        None,
        &[1, 2],
    );
    let out = push_chunk(
        &mut assembler,
        4,
        Fmt::Type2,
        Some(MessageHeader::Type2 {
            timestamp_delta: Duration::from_millis(0x0100_0000),
        }),
        None,
        &[3, 4],
    );
    assert_eq!(out[0].timestamp.millis(), 0x00FF_FFF0);
}

#[test]
fn a_type_3_new_message_after_a_type_0_at_or_above_2_pow_31_wraps() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let start = 0x9000_0000;
    push_chunk(
        &mut assembler,
        4,
        Fmt::Type0,
        Some(type0(start, 2)),
        None,
        &[1, 2],
    );
    let out = push_chunk(&mut assembler, 4, Fmt::Type3, None, Some(start), &[3, 4]);
    assert_eq!(out[0].timestamp.millis(), 0x2000_0000);
}

#[test]
fn a_session_driven_across_2_pow_32_ms_keeps_one_continuous_timeline() {
    use broadcast_common::modular::Unwrapper;

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut timeline = Unwrapper::new(crate::ids::TIMESTAMP_SPACE);
    let step = 0x0100_0000_u32;
    let start = u32::MAX - 3 * step;
    let mut positions = Vec::new();
    let mut observe = |messages: Vec<Message>| {
        for message in messages {
            positions.push(timeline.unwrap(u64::from(message.timestamp.millis())));
        }
    };
    observe(push_chunk(
        &mut assembler,
        4,
        Fmt::Type0,
        Some(type0(start, 2)),
        None,
        &[0, 0],
    ));
    observe(push_chunk(
        &mut assembler,
        4,
        Fmt::Type1,
        Some(type1(step, 2)),
        None,
        &[0, 0],
    ));
    for _ in 0..3 {
        observe(push_chunk(
            &mut assembler,
            4,
            Fmt::Type3,
            None,
            Some(step),
            &[0, 0],
        ));
    }
    for _ in 0..3 {
        observe(push_chunk(
            &mut assembler,
            4,
            Fmt::Type2,
            Some(MessageHeader::Type2 {
                timestamp_delta: Duration::from_millis(u64::from(step)),
            }),
            None,
            &[0, 0],
        ));
    }
    assert_eq!(positions.len(), 8);
    for pair in positions.windows(2) {
        assert_eq!(pair[1] - pair[0], i128::from(step));
    }
    assert!(positions[7] > i128::from(u32::MAX));
}

const RETENTION_LIMITS: ChunkLimits = ChunkLimits {
    max_chunk_size: MAX_CHUNK_SIZE,
    max_message_len: 64 * 1024,
    max_csids: 32,
    max_in_progress_bytes: 64 * 1024 * 32,
};

#[test]
fn aborted_interrupted_and_discarded_messages_give_their_allocation_back() {
    let mut writer = ChunkWriter::new();
    let mut assembler = ChunkAssembler::new(RETENTION_LIMITS);
    let big = (64 * 1024) as usize;
    for csid in 3..3 + 32u32 {
        let message = msg(csid, 1, MessageTypeId::Video, 1, vec![0xAB; big]);
        let bytes = writer.write(&message).unwrap();
        let whole_chunks_but_one = TYPE0_LEN + 1 + 128 + (big / 128 - 2) * 129;
        let held = assembler.push(&bytes[..whole_chunks_but_one]).unwrap();
        assert!(held.is_empty());
        match csid % 3 {
            0 => assembler.abort(ChunkStreamId::new(csid)),
            1 => {
                let fresh = msg(csid, 2, MessageTypeId::Audio, 1, vec![1; 4]);
                let fresh_bytes = writer.write(&fresh).unwrap();
                assert_eq!(assembler.push(&fresh_bytes).unwrap().len(), 1);
            }
            _ => {
                let over = msg(csid, 3, MessageTypeId::Video, 1, vec![0; big + 128]);
                let over_bytes = writer.write(&over).unwrap();
                assert!(assembler.push(&over_bytes).unwrap().is_empty());
            }
        }
    }
    assert_eq!(assembler.in_progress_bytes, 0);
    assert!(
        assembler.retained_payload_bytes() < big,
        "{} bytes still held after every message was dropped",
        assembler.retained_payload_bytes()
    );
}

#[test]
fn an_over_limit_message_in_one_huge_chunk_is_dropped_as_it_arrives() {
    let limits = ChunkLimits {
        max_chunk_size: MAX_CHUNK_SIZE,
        max_message_len: 50,
        max_csids: 8,
        max_in_progress_bytes: 100,
    };
    let chunk = ChunkSize::new(1 << 20).unwrap();
    let mut writer = ChunkWriter::new();
    writer.set_chunk_size(chunk);
    let mut assembler = ChunkAssembler::new(limits).with_chunk_size(chunk);
    let over = msg(4, 1, MessageTypeId::Video, 1, vec![0x55; 10_000]);
    let after = msg(4, 2, MessageTypeId::Audio, 1, vec![0x66; 5]);
    let mut wire = writer.write(&over).unwrap();
    wire.extend_from_slice(&writer.write(&after).unwrap());

    let mut delivered = Vec::new();
    for piece in wire.chunks(64) {
        assembler.feed(piece);
        while let Some(message) = assembler.next_message().unwrap() {
            delivered.push(message);
        }
        assert!(
            assembler.pending.len() <= 64 + 16,
            "{}",
            assembler.pending.len()
        );
    }
    assert_eq!(delivered, vec![after]);
    assert_eq!(assembler.take_damage().len(), 1);
}

#[test]
fn a_caller_limit_of_usize_max_does_not_overflow_the_receive_backstop() {
    let mut assembler =
        ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(usize::MAX);
    assembler.feed(&[0u8; 16]);
    assert!(assembler.next_message().is_ok());
}

#[test]
fn assembler_type2_on_unseen_csid_is_malformed() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type2,
            chunk_stream_id: ChunkStreamId::new(9),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type2 {
            timestamp_delta: Duration::from_millis(5),
        },
    );
    assert!(matches!(
        assembler.push(&input),
        Err(RtmpError::ChunkStreamState {
            chunk_stream_id: 9,
            ..
        })
    ));
}

/// A peer that announces a chunk size below 128 (wire-legal — §5.4.1
/// only recommends `SHOULD >= 128` for a *sender* choosing what to
/// announce, the hard floor is `MUST >= 1`) must be parsed at exactly
/// that size: this crate does not get to unilaterally decide the peer
/// under-chunked and reinterpret its bytes at a larger boundary,
/// because the peer already framed every subsequent chunk at the size
/// it announced. Regression for a prior version of this fix that
/// clamped an incoming announcement up to a 128-byte floor, which would
/// have misparsed exactly this stream.
#[test]
fn assembler_honours_a_peer_announced_chunk_size_below_128() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    assembler.set_chunk_size(ChunkSize::new(64).expect("a valid chunk size"));
    assert_eq!(
        assembler.chunk_size,
        ChunkSize::new(64).expect("a valid chunk size"),
        "the announced size must not be clamped up"
    );

    let payload: Vec<u8> = (0u32..150).map(|i| (i % 251) as u8).collect();
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(9),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0),
            message_length: payload.len() as u32,
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(0),
        },
    );
    input.extend_from_slice(&payload[0..64]);
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(9),
        },
    );
    input.extend_from_slice(&payload[64..128]);
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(9),
        },
    );
    input.extend_from_slice(&payload[128..]);

    let out = assembler.push(&input).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].payload, payload);
}

#[test]
fn assembler_set_chunk_size_zero_is_floored_to_one() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    assert!(ChunkSize::new(0).is_err(), "a chunk size of 0 is rejected");
    assembler.set_chunk_size(ChunkSize::MIN);

    // A message chunked consistently with the floored size (1 payload
    // byte per physical chunk) still assembles correctly — the floor
    // makes progress possible rather than wedging on every push.
    let csid = 41;
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(1),
            message_length: 3,
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(0),
        },
    );
    input.push(0xAA);
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    input.push(0xBB);
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    input.push(0xCC);

    let out = assembler.push(&input).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].payload, vec![0xAA, 0xBB, 0xCC]);
}

// ── Remote-DoS caps (excessive-allocation guard) ────────────────────

/// A complete, well-formed one-chunk message on `csid`: a Type 0 header
/// declaring `message_length == payload.len()`, immediately followed by
/// `payload` (so it fits in the default 128-byte chunk size and
/// completes in a single chunk).
fn single_chunk(csid: u32, payload: &[u8]) -> Vec<u8> {
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0),
            message_length: payload.len() as u32,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
        },
    );
    input.extend_from_slice(payload);
    input
}

#[test]
fn oversized_message_length_header_is_rejected_without_allocating() {
    // Mutation check: a Type 0 header claims a ~16 MiB message_length
    // (the max a 24-bit field can encode) but only ever supplies a
    // single default-chunk-size (128-byte) slice of payload after it —
    // exactly the shape of the excessive-allocation DoS (the peer never
    // has to send anywhere near the claimed length). The message is
    // consumed without being buffered: no reservation is taken (so no
    // `message_length`-sized allocation can happen), it is reported once,
    // and a later complete message on another chunk stream still frames.
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(9),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0),
            message_length: 0x00FF_FFFF, // ~16 MiB: the largest 24-bit value.
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
        },
    );
    input.extend(core::iter::repeat_n(0u8, DEFAULT_CHUNK_SIZE_VALUE as usize));

    let out = assembler
        .push(&input)
        .expect("an over-length message is skipped, not fatal");
    assert!(out.is_empty(), "a skipped message is never delivered");
    assert_eq!(
        assembler.in_progress_bytes, 0,
        "a skipped message reserves no budget, so it can allocate nothing"
    );
    assert_eq!(assembler.pending_len(), 0, "its bytes are consumed");
    let reports = assembler.take_damage();
    assert_eq!(reports.len(), 1, "the skipped message is reported");
    assert_eq!(
        reports[0].kind(),
        broadcast_core::damage::DamageKind::LimitReached
    );

    // The chunk stream is still framed: a complete message on another
    // csid still parses.
    let out = assembler
        .push(&single_chunk(BASIC_HEADER_1BYTE_MIN_CSID, &[0x5Au8; 4]))
        .expect("framing survives a skipped message");
    assert_eq!(out.len(), 1);
}

#[test]
fn message_length_at_the_cap_is_accepted() {
    // Boundary check: exactly MAX_MESSAGE_LEN must still be accepted
    // (only values strictly above the cap are rejected).
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(9),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0),
            message_length: MAX_MESSAGE_LEN,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
        },
    );
    input.extend(core::iter::repeat_n(0u8, DEFAULT_CHUNK_SIZE_VALUE as usize));

    // Not yet complete (only one chunk of a much larger message has
    // arrived) but must not be rejected outright.
    assert!(assembler.push(&input).is_ok());
}

#[test]
fn csid_flood_beyond_max_csids_is_rejected() {
    // Mutation check: fill the bound with MAX_CSIDS distinct,
    // well-formed chunk streams first (none of these may error — the
    // cap must not reject legitimate, moderate csid usage), then assert
    // that one more previously-unseen csid is rejected rather than
    // silently growing the per-csid state map without bound. Without
    // the MAX_CSIDS cap this last `push` would also return `Ok(_)`,
    // failing this test's `Err` assertion.
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    for i in 0..MAX_CSIDS {
        let csid = BASIC_HEADER_1BYTE_MIN_CSID + i as u32;
        let out = assembler
            .push(&single_chunk(csid, &[0xAB]))
            .unwrap_or_else(|e| panic!("csid {csid} (#{i}, within the bound) rejected: {e}"));
        assert_eq!(out.len(), 1);
    }

    let flood_csid = BASIC_HEADER_1BYTE_MIN_CSID + MAX_CSIDS as u32;
    let err = assembler
        .push(&single_chunk(flood_csid, &[0xCD]))
        .expect_err("a new csid beyond MAX_CSIDS must be rejected, not silently accepted");
    assert!(matches!(
        err,
        RtmpError::TooManyChunkStreams { max } if max == MAX_CSIDS
    ));
}

#[test]
fn csid_flood_cap_does_not_count_repeats_of_the_same_csid() {
    // A single csid reused for many messages must never itself trip the
    // MAX_CSIDS cap (the bound is on distinct concurrent csids, not on
    // total message count).
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    for i in 0..(MAX_CSIDS * 4) {
        let out = assembler
            .push(&single_chunk(BASIC_HEADER_1BYTE_MIN_CSID, &[i as u8]))
            .expect("repeated use of a single already-known csid must never be rejected");
        assert_eq!(out.len(), 1);
    }
}

/// A peer that announces a size above the caller's ceiling is refused, never adopted at a
/// smaller size: parsing at any size but the announced one mis-frames the rest of the stream.
#[test]
fn a_chunk_size_above_the_callers_ceiling_is_rejected_not_clamped() {
    let limits = ChunkLimits {
        max_chunk_size: 4096,
        ..TEST_CHUNK_LIMITS
    };
    let mut assembler = ChunkAssembler::new(limits);
    let above = crate::message::ChunkSize::try_new(4097).expect("a legal wire size");
    assert!(matches!(
        assembler.adopt_peer_chunk_size(above),
        Err(RtmpError::ChunkSizeOutOfRange { value: 4097 })
    ));
    assert_eq!(assembler.chunk_size.value(), DEFAULT_CHUNK_SIZE_VALUE);
    let at = crate::message::ChunkSize::try_new(4096).expect("a legal wire size");
    assembler
        .adopt_peer_chunk_size(at)
        .expect("the ceiling itself is accepted");
    assert_eq!(assembler.chunk_size.value(), 4096);
}

/// #1108/RTMP-W1: a fresh message opened on `csid` declaring
/// `declared_len` (> one chunk) payload bytes, with exactly its first
/// full chunk delivered so it commits and stays in progress. The full
/// declared length is reserved against the aggregate budget when the
/// header validates.
fn open_partial_chunk(csid: u32, declared_len: u32) -> Vec<u8> {
    let sent_len = DEFAULT_CHUNK_SIZE_VALUE as usize;
    assert!(sent_len < declared_len as usize);
    let mut input = Vec::new();
    write_serialized_ok(
        &mut input,
        &BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(csid),
        },
    );
    write_serialized_ok(
        &mut input,
        &MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0),
            message_length: declared_len,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
        },
    );
    input.extend_from_slice(&vec![0x5Au8; sent_len]);
    input
}

#[test]
fn aggregate_in_progress_bytes_across_csids_is_capped() {
    // Mutation check: MAX_MESSAGE_LEN bounds ONE message and MAX_CSIDS
    // bounds HOW MANY csids, but neither bounds the *product* — the
    // hoarder does not even have to send the bytes; N csids each with
    // a 24 KiB declaration cost one header each. Without the aggregate
    // budget every push below returns Ok and the assembler accepts
    // (MAX_MESSAGE_LEN x MAX_CSIDS) = 512 MiB of declarations per
    // connection.
    const BUDGET: usize = 64 * 1024;
    const DECL: u32 = 24 * 1024;
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(BUDGET);
    // First prove the normal-traffic path: complete messages cycling
    // every legal csid must never trip the budget (reservations are
    // released on delivery), and the csid space really is reachable.
    for i in 0..MAX_CSIDS as u32 {
        let out = assembler
            .push(&single_chunk(
                BASIC_HEADER_1BYTE_MIN_CSID + i,
                &[0x5Au8; 100],
            ))
            .expect("complete messages must never trip the budget");
        assert_eq!(out.len(), 1);
        assert_eq!(assembler.in_progress_bytes, 0);
    }
    // Now the hoarding shape: one permanently-partial 24 KiB
    // declaration per csid, each costing the hoarder only a 16-byte
    // payload fragment. 64 KiB / 24 KiB = 2 fit, so the budget must
    // trip on the third push.
    let mut hoarded = 0;
    let mut skipped = 0;
    for i in 0..MAX_CSIDS as u32 {
        let csid = BASIC_HEADER_1BYTE_MIN_CSID + i;
        let msgs = assembler
            .push(&open_partial_chunk(csid, DECL))
            .expect("an over-budget declaration is skipped, not fatal");
        assert!(msgs.is_empty(), "a partial message must not complete");
        if assembler.take_damage().is_empty() {
            assert_eq!(
                assembler.in_progress_bytes,
                (hoarded + 1) * DECL as usize,
                "each accepted declaration must reserve its full length"
            );
            hoarded += 1;
        } else {
            skipped += 1;
        }
    }
    // 64 KiB / 24 KiB = 2 partials fit: every later declaration is
    // consumed without being buffered, so nothing accumulates and the
    // connection still frames — long before the MAX_CSIDS cap could
    // stop the flood (far below the 64-csid ceiling).
    assert_eq!(
        hoarded, 2,
        "the budget must be what bounds the flood, not the csid cap"
    );
    assert_eq!(
        skipped,
        MAX_CSIDS - hoarded,
        "every declaration past the budget is reported"
    );
    assert!(
        assembler.in_progress_bytes <= BUDGET,
        "held bytes must never exceed the budget"
    );
}

#[test]
fn aggregate_in_progress_budget_trips_mid_message_and_recovers_on_completion() {
    const DECL: u32 = 200;
    let mut assembler =
        ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(DECL as usize);
    assert!(
        assembler
            .push(&open_partial_chunk(3, DECL))
            .unwrap()
            .is_empty()
    );
    assert_eq!(assembler.in_progress_bytes, DECL as usize);
    // A second declaration would need 2x DECL: it is consumed without
    // being held and reported, leaving the first message's reservation
    // and the connection intact.
    assembler
        .push(&open_partial_chunk(4, DECL))
        .expect("an over-budget declaration is skipped, not fatal");
    assert_eq!(assembler.in_progress_bytes, DECL as usize);
    let reports = assembler.take_damage();
    assert_eq!(reports.len(), 1, "the skipped message is reported");
    assert_eq!(
        reports[0].kind(),
        broadcast_core::damage::DamageKind::LimitReached
    );
    // Completing the first message still releases its reservation.
    let mut assembler =
        ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(DECL as usize);
    assembler.push(&open_partial_chunk(3, DECL)).unwrap();
    let mut tail = Vec::new();
    write_serialized_ok(
        &mut tail,
        &BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(3),
        },
    );
    tail.extend_from_slice(&vec![
        0x11u8;
        DECL as usize - DEFAULT_CHUNK_SIZE_VALUE as usize
    ]);
    let out = assembler.push(&tail).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].payload.len(), DECL as usize);
    assert_eq!(assembler.in_progress_bytes, 0);
    assembler
        .push(&open_partial_chunk(5, DECL))
        .expect("freed budget must be reusable");
    assert_eq!(assembler.in_progress_bytes, DECL as usize);
}

#[test]
fn aggregate_in_progress_budget_unchanged_by_completed_messages() {
    // Many complete messages through a tight budget must never trip
    // the cap (payload leaves the budget the moment it is delivered),
    // proving the cap bounds *stuck* bytes, not throughput.
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(16);
    for i in 0..50u32 {
        let out = assembler
            .push(&single_chunk(BASIC_HEADER_1BYTE_MIN_CSID, &[i as u8; 15]))
            .expect("completed messages must not count toward the budget");
        assert_eq!(out.len(), 1);
    }
    assert_eq!(assembler.in_progress_bytes, 0);
}

/// r08-RTMP-C1 regression: reassembling a large message split into many
/// small physical chunks (here, chunk size 1 — the wire's own hard
/// floor, `MUST >= 1`, and the shape the original finding used) must do
/// O(`message_length`) total payload-copying work, not
/// O(`message_length`^2 / `chunk_size`). Measured directly via the
/// `#[cfg(test)]` byte-copy hook rather than a wall-clock bound (a
/// wall-clock bound is inherently flaky under load; this one instead
/// asserts the exact quantity the fix changes).
///
/// Pre-fix, at `MAX_MESSAGE_LEN` (8 MiB) split into 1-byte chunks
/// (~8.4 million of them), the old "clone the whole accumulated payload
/// on every continuation chunk" code would have copied on the order of
/// `sum(1, 2, ..., 8 MiB) ~= 8MiB^2 / 2` bytes — many terabytes, not
/// safely runnable here (would allocate far beyond a reasonable test
/// budget). A *smaller*-scale version of this same shape was run
/// directly against the pre-fix code (64 KiB / 256 KiB at chunk size 1)
/// and confirmed the quadratic blowup (wall-clock time scaled ~11x for
/// a 4x size increase) before this fix landed; see brief/PR notes.
#[test]
fn reassembling_an_8mib_message_at_chunk_size_one_is_linear_not_quadratic() {
    let payload: Vec<u8> = (0..MAX_MESSAGE_LEN).map(|i| (i % 251) as u8).collect();
    let original = msg(10, 0, MessageTypeId::Video, 1, payload.clone());

    let mut writer = ChunkWriter::new();
    writer.set_chunk_size(ChunkSize::MIN);
    let bytes = writer.write(&original).unwrap();

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_chunk_size(ChunkSize::MIN);

    reset_payload_bytes_copied_for_test();
    let out = assembler.push(&bytes).unwrap();
    let copied = payload_bytes_copied_for_test();

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].payload, payload);

    // Generous (4x message length) but already far below what the old
    // quadratic code would have copied (~4 million x message length at
    // this size/chunk_size) — this bound is only reachable by O(n)
    // reassembly.
    assert!(
        copied <= payload.len() * 4,
        "copied {copied} bytes reassembling a {}-byte message at chunk \
             size 1 — quadratic behaviour crept back in",
        payload.len()
    );
}

fn msg_on_csid(csid: u32) -> Message {
    Message {
        chunk_stream_id: ChunkStreamId::new(csid),
        timestamp: Timestamp::from_millis(0),
        message_type_id: MessageTypeId::CommandAmf0,
        message_stream_id: MessageStreamId::new(1),
        payload: vec![1, 2, 3],
    }
}

#[test]
fn write_rejects_out_of_range_chunk_stream_id_without_panicking() {
    let mut w = ChunkWriter::new();
    for bad in [0u32, 1, 65600, u32::MAX] {
        match w.write(&msg_on_csid(bad)) {
            Err(RtmpError::InvalidChunkStreamId { chunk_stream_id }) => {
                assert_eq!(chunk_stream_id, bad);
            }
            other => panic!("csid {bad}: expected InvalidChunkStreamId, got {other:?}"),
        }
    }
    for ok in [2u32, 63, 64, 319, 320, 65599] {
        assert!(
            w.write(&msg_on_csid(ok)).is_ok(),
            "csid {ok} must be accepted"
        );
    }
}

/// csid 320 needs the three-byte basic header form; the assembler derives
/// the header length from the wire marker.
#[test]
fn csid_320_three_byte_basic_header_reassembles() {
    let mut writer = ChunkWriter::new();
    let original = Message {
        chunk_stream_id: ChunkStreamId::new(320),
        timestamp: Timestamp::from_millis(5),
        message_type_id: MessageTypeId::Video,
        message_stream_id: MessageStreamId::new(1),
        payload: vec![0xAB; 300],
    };
    let bytes = writer.write(&original).unwrap();
    let rel = 320 - BASIC_HEADER_CSID_OFFSET;
    assert_eq!(bytes[0], BASIC_HEADER_3BYTE_MARKER);
    assert_eq!(bytes[1], rel as u8);
    assert_eq!(bytes[2], (rel >> 8) as u8);

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out = assembler.push(&bytes).unwrap();
    assert_eq!(out, vec![original]);
}

/// Type 1/2 headers that used the Extended Timestamp must make their
/// Type 3 continuation consume it too, or every later byte mis-frames.
#[test]
fn type1_type2_and_type3_extended_timestamp_chunks_reassemble() {
    const EXT: u32 = 0x0100_0000;

    let mut a = Vec::new();
    a.push(0x04);
    a.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x00, 0x00, 200, 9, 1, 0, 0, 0]);
    a.extend_from_slice(&EXT.to_be_bytes());
    a.extend_from_slice(&[0xAAu8; 128]);
    a.push(0xC4);
    a.extend_from_slice(&EXT.to_be_bytes());
    a.extend_from_slice(&[0xABu8; 72]);

    let mut b = Vec::new();
    b.push(0x44);
    b.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x00, 0x00, 200, 8]);
    b.extend_from_slice(&EXT.to_be_bytes());
    b.extend_from_slice(&[0xB0u8; 128]);
    b.push(0xC4);
    b.extend_from_slice(&EXT.to_be_bytes());
    b.extend_from_slice(&[0xB1u8; 72]);

    let mut c = Vec::new();
    c.push(0x84);
    c.extend_from_slice(&[0xFF, 0xFF, 0xFF]);
    c.extend_from_slice(&EXT.to_be_bytes());
    c.extend_from_slice(&[0xC0u8; 128]);
    c.push(0xC4);
    c.extend_from_slice(&EXT.to_be_bytes());
    c.extend_from_slice(&[0xC1u8; 72]);

    let mut wire = Vec::new();
    wire.extend_from_slice(&a);
    wire.extend_from_slice(&b);
    wire.extend_from_slice(&c);

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let out = assembler.push(&wire).unwrap();
    assert_eq!(out.len(), 3);
    assert_eq!(out[0].chunk_stream_id, ChunkStreamId::new(4));
    assert_eq!(out[0].timestamp.millis(), 0x0100_0000);
    assert_eq!(out[0].message_type_id, MessageTypeId::Video);
    assert_eq!(out[0].message_stream_id, MessageStreamId::new(1));
    assert_eq!(&out[0].payload[..128], &vec![0xAAu8; 128][..]);
    assert_eq!(&out[0].payload[128..], &vec![0xABu8; 72][..]);

    assert_eq!(out[1].timestamp.millis(), 0x0200_0000);
    assert_eq!(out[1].message_type_id, MessageTypeId::Audio);
    assert_eq!(out[1].payload.len(), 200);
    assert_eq!(&out[1].payload[128..], &vec![0xB1u8; 72][..]);

    assert_eq!(out[2].timestamp.millis(), 0x0300_0000);
    assert_eq!(out[2].message_type_id, MessageTypeId::Audio);
    assert_eq!(out[2].message_stream_id, MessageStreamId::new(1));
    assert_eq!(&out[2].payload[128..], &vec![0xC1u8; 72][..]);

    // The writer's Type 0 + Type 3 framing for the first message is
    // byte-for-byte the hand-written chunk stream above.
    let mut writer = ChunkWriter::new();
    assert_eq!(writer.write(&out[0]).unwrap(), a);
}

#[test]
fn message_header_serialized_len_counts_the_extended_timestamp() {
    let type0_ext = MessageHeader::Type0 {
        timestamp: Timestamp::from_millis(EXTENDED_TIMESTAMP_MARKER),
        message_length: 1,
        message_type_id: MessageTypeId::Video,
        message_stream_id: MessageStreamId::new(1),
    };
    assert_eq!(type0_ext.serialized_len(), 15);
    let type0 = MessageHeader::Type0 {
        timestamp: Timestamp::from_millis(EXTENDED_TIMESTAMP_MARKER - 1),
        message_length: 1,
        message_type_id: MessageTypeId::Video,
        message_stream_id: MessageStreamId::new(1),
    };
    assert_eq!(type0.serialized_len(), 11);

    let type1_ext = MessageHeader::Type1 {
        timestamp_delta: Duration::from_millis(u64::from(EXTENDED_TIMESTAMP_MARKER)),
        message_length: 1,
        message_type_id: MessageTypeId::Audio,
    };
    assert_eq!(type1_ext.serialized_len(), 11);
    let type1 = MessageHeader::Type1 {
        timestamp_delta: Duration::from_millis(u64::from(EXTENDED_TIMESTAMP_MARKER - 1)),
        message_length: 1,
        message_type_id: MessageTypeId::Audio,
    };
    assert_eq!(type1.serialized_len(), 7);

    let type2_ext = MessageHeader::Type2 {
        timestamp_delta: Duration::from_millis(u64::from(EXTENDED_TIMESTAMP_MARKER)),
    };
    assert_eq!(type2_ext.serialized_len(), 7);
    let type2 = MessageHeader::Type2 {
        timestamp_delta: Duration::from_millis(u64::from(EXTENDED_TIMESTAMP_MARKER - 1)),
    };
    assert_eq!(type2.serialized_len(), 3);

    let mut buf = [0u8; 11];
    assert_eq!(type1_ext.serialize_into(&mut buf).unwrap(), 11);
    let mut buf = [0u8; 7];
    assert_eq!(type2_ext.serialize_into(&mut buf).unwrap(), 7);
}

/// A Type 1/2 header whose delta passes the top of the 32-bit timestamp
/// wraps to the sum modulo 2^32.
#[test]
fn a_type1_or_type2_delta_past_the_top_wraps_to_the_sum_modulo_2_pow_32() {
    const MAX_MS: u32 = u32::MAX;
    let type0 = |length: u32| {
        let mut bytes = Vec::new();
        bytes.push(0x04);
        bytes.extend_from_slice(&[0xFF, 0xFF, 0xFF]);
        bytes.extend_from_slice(&[0, 0, length as u8]);
        bytes.push(9);
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&MAX_MS.to_be_bytes());
        bytes
    };
    let mut base = type0(1);
    base.push(0x00); // one payload byte completes the message

    let mut type1 = base.clone();
    type1.push(0x44);
    type1.extend_from_slice(&[0x00, 0x00, 0x02, 0x00, 0x00, 0x01, 0x09, 0x00]);
    let out = ChunkAssembler::new(TEST_CHUNK_LIMITS).push(&type1).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[1].timestamp.millis(), 1);

    let mut type2 = base;
    type2.push(0x84);
    type2.extend_from_slice(&[0x00, 0x00, 0x02, 0x00]);
    let out = ChunkAssembler::new(TEST_CHUNK_LIMITS).push(&type2).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[1].timestamp.millis(), 1);
}

/// A Type 3 chunk that starts a new message re-applies the inherited
/// delta; the sum wraps modulo 2^32.
#[test]
fn type3_new_message_timestamp_past_the_top_wraps_to_the_sum_modulo_2_pow_32() {
    const MAX_MS: u32 = u32::MAX;
    let mut wire = Vec::new();
    wire.push(0x04);
    wire.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x01, 0x09, 1, 0, 0, 0]);
    wire.extend_from_slice(&MAX_MS.to_be_bytes());
    wire.push(0x00); // completes the one-byte message
    wire.push(0xC4);
    wire.extend_from_slice(&MAX_MS.to_be_bytes()); // inherited extended field
    wire.push(0x00);
    let out = ChunkAssembler::new(TEST_CHUNK_LIMITS).push(&wire).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[1].timestamp.millis(), u32::MAX - 1);
}

/// The receive-buffer backstop trips one byte past twice the
/// in-progress budget.
#[test]
fn receive_buffer_backstop_is_twice_the_in_progress_budget() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(8);
    assembler.feed(&[0u8; 16]);
    assert!(assembler.next_message().is_ok());

    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(8);
    assembler.feed(&[0u8; 17]);
    match assembler.next_message() {
        Err(RtmpError::InputBudgetExceeded { max }) => assert_eq!(max, 16),
        other => panic!("expected InputBudgetExceeded, got {other:?}"),
    }
}

#[test]
fn compact_drops_only_the_consumed_prefix() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    assembler.pending.extend_from_slice(b"abcdef");
    assembler.cursor = 4;
    assembler.compact();
    assert_eq!(assembler.pending.as_slice(), b"ef");
    assert_eq!(assembler.cursor, 0);
}

#[test]
fn swap_pending_returns_only_the_unconsumed_bytes() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    assembler.pending.extend_from_slice(b"abcde");
    assembler.cursor = 2;
    let restored = assembler.swap_pending(b"xyz");
    assert_eq!(restored.as_slice(), b"cde");
    assert_eq!(assembler.pending.as_slice(), b"xyz");
    assert_eq!(assembler.cursor, 0);
}

#[test]
fn pending_len_counts_the_unparsed_bytes() {
    let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    assembler.feed(b"abc");
    assert_eq!(assembler.pending_len(), 3);
    assembler.feed(b"de");
    assert_eq!(assembler.pending_len(), 5);
}

/// Pre-fix compaction: drain the consumed prefix after every returned
/// message, before the next one is parsed. Kept as the oracle for the
/// deferred-compaction path.
struct OldCompaction {
    inner: ChunkAssembler,
}

impl OldCompaction {
    fn next_message(&mut self) -> Result<Option<Message>> {
        let message = self.inner.next_message()?;
        self.inner.compact();
        Ok(message)
    }
}

fn random_u64(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

fn generated_message(csid: u32, timestamp: u32, payload: Vec<u8>) -> Message {
    Message {
        chunk_stream_id: ChunkStreamId::new(csid),
        timestamp: Timestamp::from_millis(timestamp),
        message_type_id: MessageTypeId::Audio,
        message_stream_id: MessageStreamId::new(1),
        payload,
    }
}

fn generated_wire(seed: u64, count: usize) -> Vec<u8> {
    let mut state = seed;
    let mut writer = ChunkWriter::new();
    let mut wire = Vec::new();
    for index in 0..count {
        let length = (random_u64(&mut state) % 400) as usize;
        let csid = 3 + (random_u64(&mut state) % 5) as u32;
        let payload = (0..length).map(|_| random_u64(&mut state) as u8).collect();
        wire.extend_from_slice(
            &writer
                .write(&generated_message(csid, index as u32, payload))
                .unwrap(),
        );
    }
    wire
}

fn compare_with_oracle(wire: &[u8], step: usize) {
    let mut new = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut old = OldCompaction {
        inner: ChunkAssembler::new(TEST_CHUNK_LIMITS),
    };
    let mut offset = 0usize;
    while offset < wire.len() || new.pending_len() > 0 {
        let take = step.min(wire.len() - offset);
        new.feed(&wire[offset..offset + take]);
        old.inner.feed(&wire[offset..offset + take]);
        offset += take;
        assert_eq!(new.pending_len(), old.inner.pending_len());
        loop {
            let got = format!("{:?}", new.next_message());
            let want = format!("{:?}", old.next_message());
            assert_eq!(got, want, "message mismatch at offset {offset}");
            assert_eq!(new.pending_len(), old.inner.pending_len());
            assert_eq!(new.take_damage(), old.inner.take_damage());
            if got == "Ok(None)" || got.starts_with("Err(") {
                break;
            }
        }
        if take == 0 {
            break;
        }
    }
}

/// A message drained before the next `feed` leaves a deferred cursor in
/// place; both assemblers must still agree on pending bytes and the
/// messages that follow.
fn compare_with_oracle_midfeed(wire: &[u8]) {
    let mut new = ChunkAssembler::new(TEST_CHUNK_LIMITS);
    let mut old = OldCompaction {
        inner: ChunkAssembler::new(TEST_CHUNK_LIMITS),
    };
    let split = wire.len() / 2;
    new.feed(&wire[..split]);
    old.inner.feed(&wire[..split]);
    assert_eq!(
        format!("{:?}", new.next_message()),
        format!("{:?}", old.next_message())
    );
    new.feed(&wire[split..]);
    old.inner.feed(&wire[split..]);
    assert_eq!(new.pending_len(), old.inner.pending_len());
    loop {
        let got = format!("{:?}", new.next_message());
        let want = format!("{:?}", old.next_message());
        assert_eq!(got, want);
        assert_eq!(new.take_damage(), old.inner.take_damage());
        if got == "Ok(None)" || got.starts_with("Err(") {
            break;
        }
    }
}

#[test]
fn deferred_compaction_matches_per_message_drain() {
    let generated = generated_wire(0xC0FFEE, 64);
    compare_with_oracle(&generated, generated.len());
    compare_with_oracle(&generated, 1);
    compare_with_oracle(&generated, 97);
    compare_with_oracle_midfeed(&generated);

    let fixture = test_fixtures::read("flv/av.flv");
    let mut writer = ChunkWriter::new();
    let mut wire = Vec::new();
    for (index, chunk) in fixture.chunks(97).enumerate() {
        wire.extend_from_slice(
            &writer
                .write(&generated_message(6, index as u32, chunk.to_vec()))
                .unwrap(),
        );
    }
    compare_with_oracle(&wire, wire.len());
    compare_with_oracle(&wire, 1);
    compare_with_oracle(&wire, 251);
    compare_with_oracle_midfeed(&wire);
}

#[test]
fn a_non_minimal_basic_header_form_is_framed_by_its_wire_marker() {
    let rel = 100 - BASIC_HEADER_CSID_OFFSET;
    let mut wire = vec![BASIC_HEADER_3BYTE_MARKER, rel as u8, (rel >> 8) as u8];
    wire.extend_from_slice(&[0, 0, 7, 0, 0, 3, MessageTypeId::Audio.to_u8(), 1, 0, 0, 0]);
    wire.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
    let out = ChunkAssembler::new(TEST_CHUNK_LIMITS).push(&wire).unwrap();
    assert_eq!(
        out,
        vec![msg(100, 7, MessageTypeId::Audio, 1, vec![0xAA, 0xBB, 0xCC])]
    );
}

#[test]
fn a_basic_header_reports_the_bytes_its_wire_form_took() {
    let two = BasicHeader::parse_with_len(&[0x00, 36]).unwrap();
    assert_eq!(two.1, 2);
    let three = BasicHeader::parse_with_len(&[0x01, 0, 1]).unwrap();
    assert_eq!(three.1, 3);
    let one = BasicHeader::parse_with_len(&[0x05]).unwrap();
    assert_eq!(one.1, 1);
}
