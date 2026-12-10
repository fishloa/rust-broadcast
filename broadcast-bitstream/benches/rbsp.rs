//! RBSP unescape/escape throughput: a large NAL carrying 1% emulation-prevention bytes.
//!
//! Seed bytes come from a committed H.264 capture through `test_fixtures`; the
//! escape placement is deterministic so runs are comparable.

use broadcast_bitstream::rbsp;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;

const NAL_LEN: usize = 64 * 1024;

fn nal() -> Vec<u8> {
    let seed = test_fixtures::read("ts/h264-aac.ts");
    let mut data = Vec::with_capacity(NAL_LEN);
    let mut index = 0;
    while data.len() < NAL_LEN {
        if data.len() >= 2 && data[data.len() - 1] == 0 && data[data.len() - 2] == 0 {
            data.push(0x03);
        }
        if data.len() < NAL_LEN {
            data.push(seed[index % seed.len()]);
            index += 1;
        }
    }
    data.truncate(NAL_LEN);
    data
}

fn bench_rbsp(c: &mut Criterion) {
    let escaped = nal();
    let plain = rbsp::unescape(&escaped);
    let mut group = c.benchmark_group("rbsp");
    group.throughput(Throughput::Bytes(escaped.len() as u64));
    group.bench_function("unescape_64k", |b| {
        b.iter(|| rbsp::unescape(black_box(&escaped)));
    });
    group.bench_function("escape_64k", |b| {
        b.iter(|| rbsp::escape(black_box(&plain)));
    });
    group.finish();
}

criterion_group!(benches, bench_rbsp);
criterion_main!(benches);
