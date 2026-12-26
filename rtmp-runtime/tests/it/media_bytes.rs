//! `ChunkAssembler::media_bytes_received`: the payload bytes of audio, video, data and aggregate
//! messages as they arrive, whole or not; never the bytes of control or command messages.

use rtmp_runtime::chunk::{ChunkAssembler, ChunkWriter, Message};
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::{ChunkSize, MessageTypeId, ProtocolControl, UserControl};

use crate::support::CHUNK_LIMITS;

const SMALL_CHUNK: u32 = 128;
const VIDEO_CSID: u32 = 6;
const AUDIO_CSID: u32 = 4;
const STREAM: u32 = 1;

fn message(csid: u32, kind: MessageTypeId, len: usize) -> Message {
    Message {
        chunk_stream_id: ChunkStreamId::new(csid),
        timestamp: Timestamp::from_millis(0),
        message_type_id: kind,
        message_stream_id: MessageStreamId::new(STREAM),
        payload: vec![0x5A; len],
    }
}

fn writer(chunk: u32) -> ChunkWriter {
    let mut w = ChunkWriter::new();
    w.set_chunk_size(ChunkSize::new(chunk).unwrap());
    w
}

fn assembler(chunk: u32) -> ChunkAssembler {
    let mut a = ChunkAssembler::new(CHUNK_LIMITS).with_chunk_size(ChunkSize::new(chunk).unwrap());
    a.set_media_stream(Some(MessageStreamId::new(STREAM)));
    a
}

fn drain(a: &mut ChunkAssembler) -> usize {
    let mut n = 0;
    while a.next_message().unwrap().is_some() {
        n += 1;
    }
    n
}

fn push(a: &mut ChunkAssembler, bytes: &[u8]) -> usize {
    a.feed(bytes);
    drain(a)
}

#[test]
fn control_and_command_messages_are_not_media() {
    let mut a = assembler(SMALL_CHUNK);
    let mut w = writer(SMALL_CHUNK);
    let mut wire = Vec::new();
    wire.extend(
        w.write(&UserControl::PingRequest(7).to_message().unwrap())
            .unwrap(),
    );
    wire.extend(
        w.write(&ProtocolControl::WindowAckSize(1000).to_message())
            .unwrap(),
    );
    wire.extend(
        w.write(&message(3, MessageTypeId::CommandAmf0, 300))
            .unwrap(),
    );
    assert_eq!(push(&mut a, &wire), 3);
    assert_eq!(a.media_bytes_received(), 0);
}

#[test]
fn every_media_type_counts_its_payload() {
    let mut a = assembler(SMALL_CHUNK);
    let mut w = writer(SMALL_CHUNK);
    let kinds = [
        MessageTypeId::Audio,
        MessageTypeId::Video,
        MessageTypeId::DataAmf0,
        MessageTypeId::Aggregate,
    ];
    let mut expected = 0u64;
    for (i, kind) in kinds.into_iter().enumerate() {
        let len = 200 + i;
        let wire = w.write(&message(4 + i as u32, kind, len)).unwrap();
        assert_eq!(push(&mut a, &wire), 1);
        expected += len as u64;
        assert_eq!(a.media_bytes_received(), expected, "{kind:?}");
    }
}

#[test]
fn a_chunk_split_across_reads_counts_each_payload_byte_once() {
    let mut a = assembler(SMALL_CHUNK);
    let wire = writer(SMALL_CHUNK)
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 300))
        .unwrap();
    let header = 12;
    assert_eq!(push(&mut a, &wire[..header - 1]), 0);
    assert_eq!(
        a.media_bytes_received(),
        0,
        "a partial header is no payload"
    );
    assert_eq!(push(&mut a, &wire[header - 1..header + 50]), 0);
    assert_eq!(a.media_bytes_received(), 50);
    assert_eq!(push(&mut a, &[]), 0);
    assert_eq!(
        a.media_bytes_received(),
        50,
        "nothing arrived, nothing grew"
    );
    assert_eq!(push(&mut a, &wire[header + 50..header + 80]), 0);
    assert_eq!(a.media_bytes_received(), 80);
    assert_eq!(push(&mut a, &wire[header + 80..]), 1);
    assert_eq!(a.media_bytes_received(), 300);
}

#[test]
fn one_byte_reads_count_every_payload_byte_and_only_those() {
    let mut a = assembler(SMALL_CHUNK);
    let wire = writer(SMALL_CHUNK)
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 300))
        .unwrap();
    let mut last = 0;
    for byte in &wire {
        push(&mut a, core::slice::from_ref(byte));
        let now = a.media_bytes_received();
        assert!(now == last || now == last + 1, "{last} -> {now}");
        last = now;
    }
    assert_eq!(last, 300);
}

#[test]
fn interleaved_chunk_streams_add_up() {
    let mut a = assembler(SMALL_CHUNK);
    let mut w = writer(SMALL_CHUNK);
    let video = w
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 300))
        .unwrap();
    let audio = w
        .write(&message(AUDIO_CSID, MessageTypeId::Audio, 300))
        .unwrap();
    let chunk = |wire: &[u8], i: usize| {
        let first = 12 + SMALL_CHUNK as usize;
        let step = 1 + SMALL_CHUNK as usize;
        match i {
            0 => wire[..first].to_vec(),
            1 => wire[first..first + step].to_vec(),
            _ => wire[first + step..].to_vec(),
        }
    };
    let mut wire = Vec::new();
    for i in 0..3 {
        wire.extend(chunk(&video, i));
        wire.extend(chunk(&audio, i));
    }
    let mut messages = 0;
    for piece in wire.chunks(37) {
        messages += push(&mut a, piece);
    }
    assert_eq!(messages, 2);
    assert_eq!(a.media_bytes_received(), 600);
}

#[test]
fn an_abort_keeps_what_arrived_and_adds_nothing() {
    let mut a = assembler(SMALL_CHUNK);
    let mut w = writer(SMALL_CHUNK);
    let wire = w
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 300))
        .unwrap();
    let first = 12 + SMALL_CHUNK as usize;
    push(&mut a, &wire[..first]);
    assert_eq!(a.media_bytes_received(), u64::from(SMALL_CHUNK));
    let abort = w
        .write(
            &ProtocolControl::Abort {
                chunk_stream_id: VIDEO_CSID,
            }
            .to_message(),
        )
        .unwrap();
    a.abort(ChunkStreamId::new(VIDEO_CSID));
    push(&mut a, &abort);
    assert_eq!(a.media_bytes_received(), u64::from(SMALL_CHUNK));
    let next = writer(SMALL_CHUNK)
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 90))
        .unwrap();
    assert_eq!(push(&mut a, &next), 1);
    assert_eq!(a.media_bytes_received(), u64::from(SMALL_CHUNK) + 90);
}

#[test]
fn messages_after_a_chunk_size_change_count_in_full() {
    let mut a = assembler(SMALL_CHUNK);
    let mut w = writer(SMALL_CHUNK);
    let before = w
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 300))
        .unwrap();
    assert_eq!(push(&mut a, &before), 1);
    a.set_chunk_size(ChunkSize::new(64).unwrap());
    w.set_chunk_size(ChunkSize::new(64).unwrap());
    let after = w
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 300))
        .unwrap();
    assert_eq!(push(&mut a, &after), 1);
    assert_eq!(a.media_bytes_received(), 600);
}

#[test]
fn a_message_over_the_length_ceiling_still_counts_as_it_is_consumed() {
    let limits = CHUNK_LIMITS.with_max_message_len(100);
    let mut a = ChunkAssembler::new(limits).with_chunk_size(ChunkSize::new(SMALL_CHUNK).unwrap());
    a.set_media_stream(Some(MessageStreamId::new(STREAM)));
    let wire = writer(SMALL_CHUNK)
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 300))
        .unwrap();
    for piece in wire.chunks(50) {
        push(&mut a, piece);
    }
    assert_eq!(a.media_bytes_received(), 300);
}

#[test]
fn media_the_session_would_drop_is_not_counted() {
    let mut a = assembler(SMALL_CHUNK);
    let mut w = writer(SMALL_CHUNK);
    let mut foreign = message(VIDEO_CSID, MessageTypeId::Video, 300);
    foreign.message_stream_id = MessageStreamId::new(STREAM + 1);
    let mut wire = w.write(&foreign).unwrap();
    wire.extend(w.write(&message(7, MessageTypeId::DataAmf3, 300)).unwrap());
    wire.extend(w.write(&message(8, MessageTypeId::Other(19), 300)).unwrap());
    assert_eq!(push(&mut a, &wire), 3);
    assert_eq!(a.media_bytes_received(), 0);
}

#[test]
fn nothing_counts_until_the_media_stream_is_named() {
    let mut a =
        ChunkAssembler::new(CHUNK_LIMITS).with_chunk_size(ChunkSize::new(SMALL_CHUNK).unwrap());
    let wire = writer(SMALL_CHUNK)
        .write(&message(VIDEO_CSID, MessageTypeId::Video, 300))
        .unwrap();
    assert_eq!(push(&mut a, &wire), 1);
    assert_eq!(a.media_bytes_received(), 0);
}
