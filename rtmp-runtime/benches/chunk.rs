//! Criterion benchmark for RTMP chunk reassembly of a burst of small messages.
//!
//! Feeds one 1 MiB buffer of interleaved 128-byte audio chunks and drains every
//! message, the shape a publisher produces during a short audio/data burst.

use std::hint::black_box;

use broadcast_core::{Profile, damage::Damage};
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use rtmp_runtime::chunk::{ChunkAssembler, ChunkLimits, ChunkWriter, Message};
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::MessageTypeId;

const AUDIO_CHUNK_BYTES: usize = 128;
const MESSAGE_COUNT: usize = 8192;
const AUDIO_CSID: u32 = 6;

fn limits() -> ChunkLimits {
    ChunkLimits::for_profile(Profile::Server)
}

fn burst() -> Vec<u8> {
    let mut writer = ChunkWriter::new();
    let mut out = Vec::new();
    for index in 0..MESSAGE_COUNT {
        let payload = vec![index as u8; AUDIO_CHUNK_BYTES];
        let message = Message {
            chunk_stream_id: ChunkStreamId::new(AUDIO_CSID),
            timestamp: Timestamp::from_millis(index as u32),
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(0),
            payload,
        };
        out.extend_from_slice(&writer.write(&message).expect("message fits in a chunk"));
    }
    out
}

fn drain(messages: &mut ChunkAssembler, input: &[u8]) -> (usize, usize, Vec<Damage>) {
    messages.feed(black_box(input));
    let mut count = 0usize;
    let mut bytes = 0usize;
    while let Some(message) = messages.next_message().expect("valid chunk stream") {
        bytes += message.payload.len();
        count += 1;
    }
    let damage = messages.take_damage();
    (count, bytes, damage)
}

fn bench_chunk_burst(c: &mut Criterion) {
    let wire = burst();
    assert!(
        wire.len() >= 1 << 20,
        "benchmark input must be at least 1 MiB"
    );
    let mut group = c.benchmark_group("chunk_reassembly_burst");
    group.throughput(Throughput::Bytes(wire.len() as u64));
    group.bench_function("128_byte_audio_messages", |b| {
        b.iter(|| {
            let mut assembler = ChunkAssembler::new(limits());
            drain(&mut assembler, &wire)
        });
    });
    group.finish();
}

criterion_group!(benches, bench_chunk_burst);
criterion_main!(benches);
