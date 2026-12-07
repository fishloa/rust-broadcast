//! Criterion benchmarks for the Annex B start-code scan.
//!
//! Covers:
//! - `annexb_to_length_prefixed` over every H.264 access unit of a fixture —
//!   the scan on its own, as the TS → CMAF path runs it per access unit
//! - `StreamingTsDemux` over a whole fixture (feed, finish, drain events) —
//!   the TS → IR path end to end, where the scan runs while splitting access
//!   units, classifying them and converting them to length-prefixed form

use std::hint::black_box;

use broadcast_bitstream::annexb::{annexb_to_length_prefixed, length_prefixed_to_annexb};
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use transmux::{CodecConfig, StreamingTsDemux};

/// This program's Transport Stream bounds: no PES ceiling, 4 MiB of probe
/// backlog per PID, 64 MiB across PIDs, 4 MiB for PIDs no PMT has claimed.
const TS_LIMITS: transmux::TsDemuxLimits =
    transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(core::num::NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(4 << 20)
        .with_max_probe_backlog_total_bytes(64 << 20)
        .with_max_unattributed_bytes(4 << 20)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);

// ── Fixtures (shared /fixtures/ts/) ─────────────────────────────────────────

/// Real H.264 broadcast captures.
const FIXTURES: [&str; 3] = ["france2.ts", "gulli-opengop.ts", "h264-aac-40s.ts"];

fn fixture(name: &str) -> Vec<u8> {
    test_fixtures::read(&format!("ts/{name}"))
}

/// The fixture's H.264 access units, back in Annex B form.
fn avc_access_units(ts: &[u8]) -> Vec<Vec<u8>> {
    let media = test_harness::collect::media_from_ts(ts).expect("fixture demuxes");
    media
        .tracks
        .iter()
        .filter(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .flat_map(|t| &t.samples)
        .map(|s| length_prefixed_to_annexb(&s.data).expect("length-prefixed sample"))
        .collect()
}

// ── Benchmarks ──────────────────────────────────────────────────────────────

/// `annexb_to_length_prefixed` throughput over each fixture's video.
fn bench_annexb_to_length_prefixed(c: &mut Criterion) {
    let mut group = c.benchmark_group("annexb_to_length_prefixed");
    for name in FIXTURES {
        let aus = avc_access_units(&fixture(name));
        assert!(!aus.is_empty(), "{name}: no H.264 access units");
        group.throughput(Throughput::Bytes(aus.iter().map(|a| a.len() as u64).sum()));
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut out = 0usize;
                for au in black_box(&aus) {
                    out += annexb_to_length_prefixed(au).len();
                }
                black_box(out)
            });
        });
    }
    group.finish();
}

/// `StreamingTsDemux` throughput over each whole fixture.
fn bench_streaming_ts_demux(c: &mut Criterion) {
    let mut group = c.benchmark_group("streaming_ts_demux");
    for name in FIXTURES {
        let ts = fixture(name);
        group.throughput(Throughput::Bytes(ts.len() as u64));
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut demux = StreamingTsDemux::new(TS_LIMITS);
                demux.feed(black_box(&ts)).expect("valid timing");
                demux.finish().expect("valid timing");
                let mut events = 0u64;
                while let Some(e) = demux.poll_event() {
                    black_box(&e);
                    events += 1;
                }
                black_box(events)
            });
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    bench_annexb_to_length_prefixed,
    bench_streaming_ts_demux
);
criterion_main!(benches);
