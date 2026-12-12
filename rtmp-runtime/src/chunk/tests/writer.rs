use super::*;

/// A 16 MiB (2^24) payload cannot fit the 24-bit `message_length` field
/// (#1129): unfixed, `payload.len() as u32` then the UI24 writer kept
/// only the low 24 bits, silently misframing the chunk stream with `Ok`.
#[test]
fn write_oversized_payload_errors() {
    let original = msg(4, 0, MessageTypeId::Video, 1, vec![0xABu8; 1 << 24]);
    let err = ChunkWriter::new().write(&original).unwrap_err();
    assert!(
        matches!(
            err,
            RtmpError::FieldOverflow(broadcast_core::error::FieldOverflow {
                field: "message_length",
                ..
            })
        ),
        "expected FieldOverflow for message_length, got {err:?}"
    );
}

/// The boundary: exactly (2^24 - 1) bytes still writes and reassembles.
#[test]
fn write_max_payload_message_length_field_is_exact() {
    // ChunkAssembler has its own, separate 8 MiB reassembly cap
    // (MAX_MESSAGE_LEN) below this field's 16 MiB wire max, so this
    // checks the written header bytes directly rather than
    // round-tripping through the assembler.
    let payload = vec![0xCDu8; (1 << 24) - 1];
    let original = msg(4, 0, MessageTypeId::Video, 1, payload.clone());
    let bytes = ChunkWriter::new().write(&original).unwrap();

    // BasicHeader (1 byte, csid 4) + timestamp (3 bytes) precede
    // message_length (3 bytes, §5.3.1.2.1).
    let message_length = Reader::at(&bytes, 4).u24("message length").unwrap();
    assert_eq!(message_length, (1 << 24) - 1);
}

use crate::ids::{MessageStreamId, Timestamp};

/// A SetBufferLength buffer span and a message timestamp are typed
/// values that reach the wire as whole milliseconds, and a chunk stream
/// id is a `ChunkStreamId` everywhere it is carried.
#[test]
fn typed_spans_are_carried_as_whole_milliseconds() {
    let msg = Message {
        chunk_stream_id: ChunkStreamId::new(4),
        timestamp: Timestamp::try_new(Duration::from_millis(1234)).expect("in range"),
        message_type_id: MessageTypeId::Audio,
        message_stream_id: MessageStreamId::new(7),
        payload: vec![0x01, 0x02],
    };
    let bytes = ChunkWriter::new().write(&msg).expect("write");
    let parsed = ChunkAssembler::new(TEST_CHUNK_LIMITS)
        .push(&bytes)
        .expect("parse");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].timestamp, msg.timestamp);
    assert_eq!(parsed[0].timestamp.millis(), 1234);
    assert_eq!(parsed[0].chunk_stream_id, ChunkStreamId::new(4));
    assert_eq!(parsed[0].message_stream_id.get(), 7);
}

#[test]
fn a_timestamp_past_the_wire_width_is_refused_before_serializing() {
    assert!(Timestamp::try_new(Duration::from_millis(u64::from(u32::MAX) + 1)).is_err());
}
