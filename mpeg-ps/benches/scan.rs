//! Program Stream scan throughput: unbounded-length PES data fed in small pieces.
//!
//! The seed pack header comes from a committed fixture through `test_fixtures`;
//! the bulk payload is deterministic so the run is reproducible.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use mpeg_ps::scan::{PsLimits, PsScanner};
use std::hint::black_box;

const FEED: usize = 1316;
const BULK: usize = 1 << 20;

fn unbounded_stream() -> Vec<u8> {
    let seed = test_fixtures::read("ps/ffmpeg-mpeg2video-mp2.ps");
    let pack = [
        0x00, 0x00, 0x01, 0xBA, 0x44, 0x00, 0x04, 0x00, 0x04, 0x01, 0x43, 0x36, 0x3B, 0xF8,
    ];
    let start = seed
        .windows(pack.len())
        .position(|w| w == pack)
        .unwrap_or(0);
    let mut data = seed[start..start + pack.len()].to_vec();
    data.extend_from_slice(&[0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80, 0x80, 0x05]);
    data.extend_from_slice(&[0x21, 0x00, 0x01, 0x00, 0x01]);
    for i in 0..BULK {
        data.push((i * 31 + usize::from(seed[i % seed.len()]) * 7) as u8);
    }
    data.extend_from_slice(&pack);
    data
}

fn bench_scan(c: &mut Criterion) {
    let stream = unbounded_stream();
    let limits =
        PsLimits::for_profile(broadcast_core::Profile::Server).with_max_pes_bytes(BULK + 64);
    let mut group = c.benchmark_group("scan_unbounded_pes");
    group.throughput(Throughput::Bytes(stream.len() as u64));
    group.bench_function("1316_byte_feeds", |b| {
        b.iter(|| {
            let mut scanner = PsScanner::new(limits);
            for chunk in black_box(&stream).chunks(FEED) {
                scanner.feed(chunk);
                while let Some(event) = scanner.poll().expect("scan") {
                    black_box(event);
                }
            }
            scanner.finish();
            while let Some(event) = scanner.poll().expect("scan") {
                black_box(event);
            }
        });
    });
    group.finish();
}

criterion_group!(benches, bench_scan);
criterion_main!(benches);
