//! Criterion benchmarks for the mpeg-ts hot paths: byte-stream resync and
//! continuity-aware PSI section reassembly on real fixture streams.

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;

use core::num::NonZeroUsize;
use mpeg_ts::pid::{Pid, well_known};
use mpeg_ts::resync::{PacketStride, ResyncConfig, TsResync, Unlocked};
use mpeg_ts::ts::{SectionReassembler, TsPacket};

static M6_FIXTURE: std::sync::LazyLock<Vec<u8>> =
    std::sync::LazyLock::new(|| test_fixtures::read("ts/m6-single.ts"));
static FRANCE2_FIXTURE: std::sync::LazyLock<Vec<u8>> =
    std::sync::LazyLock::new(|| test_fixtures::read("ts/france2.ts"));

const TS_PACKET_SIZE: usize = 188;
const PMT_PID: Pid = Pid::from_const(0x0100);

fn resync_fixture(data: &[u8]) -> u64 {
    let mut resync = TsResync::new(
        ResyncConfig::standard()
            .with_confirmations(
                NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS).expect("non-zero"),
            )
            .with_strides(&PacketStride::ALL)
            .with_unlocked(Unlocked::KeepWindow),
    );
    let mut packets = 0u64;
    for chunk in data.chunks(TS_PACKET_SIZE * 64) {
        packets += resync.feed(black_box(chunk)).len() as u64;
        let _ = resync.take_losses();
    }
    packets
}

fn reassemble_fixture(data: &[u8]) -> u64 {
    let mut reassembler = SectionReassembler::default();
    let mut sections = 0u64;
    for raw in data.chunks_exact(TS_PACKET_SIZE) {
        let Ok(packet) = TsPacket::parse(raw) else {
            continue;
        };
        if packet.header.pid != well_known::PAT && packet.header.pid != PMT_PID {
            continue;
        }
        let Some(payload) = packet.payload else {
            continue;
        };
        reassembler.feed_with_continuity(
            payload,
            packet.header.pusi,
            packet.header.continuity_counter,
            packet
                .adaptation_field()
                .and_then(|field| field.ok())
                .is_some_and(|field| field.discontinuity_indicator),
        );
        while reassembler.pop_section().is_some() {
            sections += 1;
        }
    }
    sections
}

fn bench_resync(c: &mut Criterion) {
    let mut group = c.benchmark_group("resync_fixture");
    for (name, data) in [
        ("m6-single", M6_FIXTURE.as_slice()),
        ("france2", FRANCE2_FIXTURE.as_slice()),
    ] {
        group.throughput(Throughput::Bytes(data.len() as u64));
        group.bench_with_input(BenchmarkId::from_parameter(name), data, |b, data| {
            b.iter(|| resync_fixture(black_box(data)));
        });
    }
    group.finish();
}

fn bench_reassemble(c: &mut Criterion) {
    let mut group = c.benchmark_group("section_reassemble_fixture");
    for (name, data) in [
        ("m6-single", M6_FIXTURE.as_slice()),
        ("france2", FRANCE2_FIXTURE.as_slice()),
    ] {
        group.throughput(Throughput::Bytes(data.len() as u64));
        group.bench_with_input(BenchmarkId::from_parameter(name), data, |b, data| {
            b.iter(|| reassemble_fixture(black_box(data)));
        });
    }
    group.finish();
}

criterion_group!(benches, bench_resync, bench_reassemble);
criterion_main!(benches);
