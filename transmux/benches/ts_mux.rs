//! Criterion benchmarks for `TsMuxStage` packet ordering and release.
//!
//! Feeds one real H.264 + AAC capture through the stage in decode order, which
//! exercises the interleaved insertion and PCR-interval release window.

use std::hint::black_box;

use broadcast_core::stage::Instant;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use test_harness::collect::{drive, media_from_ts};
use transmux::mux_stage::MuxOutput;
use transmux::{DEFAULT_PSI_INTERVAL, TsMuxStage};

const FIXTURE: &str = "ts/h264-aac.ts";

fn bench_ts_mux(c: &mut Criterion) {
    let ts = test_fixtures::read(FIXTURE);
    let media = media_from_ts(&ts).expect("fixture demuxes");
    assert!(
        media.tracks.len() >= 2,
        "fixture must have video and audio tracks"
    );
    let mut group = c.benchmark_group("ts_mux");
    group.throughput(Throughput::Bytes(ts.len() as u64));
    group.bench_function(FIXTURE, |b| {
        b.iter(|| {
            let mut stage = TsMuxStage::new(
                Some(DEFAULT_PSI_INTERVAL),
                u64::MAX,
                test_harness::limits::ts_max_pcr_fill(),
            );
            let outputs = drive(&mut stage, black_box(&media), Instant::ZERO).expect("mux");
            let mut bytes = 0usize;
            for output in outputs {
                if let MuxOutput::Bytes(chunk) = output {
                    bytes += chunk.len();
                }
            }
            black_box(bytes)
        });
    });
    group.finish();
}

criterion_group!(benches, bench_ts_mux);
criterion_main!(benches);
