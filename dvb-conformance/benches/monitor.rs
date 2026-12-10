//! `ConformanceMonitor::feed` hot path on real captures, with and without a
//! large EIT P/F sub-table set armed.

use broadcast_core::{Profile, Serialize};
use core::time::Duration;
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use dvb_conformance::ConformanceMonitor;
use dvb_si::tables::SectionVersion;
use dvb_si::tables::eit::{EitKind, EitSection, TABLE_ID_PF_ACTUAL};
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;
use std::hint::black_box;

const TS_PACKET_SIZE: usize = 188;
const EIT_HEAVY_FIXTURE: &str = "ts/france-tnt-uhf32-si-audio.ts";

fn eit_section(service_id: u16) -> Vec<u8> {
    let section = EitSection::new(
        EitKind::PresentFollowingActual,
        TABLE_ID_PF_ACTUAL,
        service_id,
        SectionVersion::new(0, true, 0, 0),
        1,
        1,
        0,
        TABLE_ID_PF_ACTUAL,
        vec![],
    );
    let mut bytes = vec![0u8; section.serialized_len()];
    section.serialize_into(&mut bytes).unwrap();
    bytes
}

fn arm_eit_subtables(monitor: &mut ConformanceMonitor, count: u16, at: Duration) {
    let mut packetiser = SectionPacketiser::new(Pid::from_wire_masked(0x0012));
    let sections: Vec<Vec<u8>> = (1..=count).map(eit_section).collect();
    let refs: Vec<&[u8]> = sections.iter().map(Vec::as_slice).collect();
    for packet in packetiser.packetise(&refs) {
        for _ in monitor.feed(&packet, at) {}
    }
}

fn feed_capture(data: &[u8], arm_eit: bool) -> u64 {
    let mut monitor = ConformanceMonitor::for_profile(Profile::Headend);
    if arm_eit {
        arm_eit_subtables(&mut monitor, 300, Duration::ZERO);
    }
    let mut events = 0u64;
    for (index, packet) in data.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let t = Duration::from_micros((index as u64) * 40);
        events += black_box(monitor.feed(black_box(packet), t)).len() as u64;
    }
    events
}

fn bench_feed(c: &mut Criterion) {
    let france2 = test_fixtures::read("ts/france2.ts");
    let eit_heavy = test_fixtures::require_bytes(EIT_HEAVY_FIXTURE, "dvb-conformance bench");
    let mut group = c.benchmark_group("monitor_feed");
    for (name, data, arm_eit) in [
        ("france2", france2.as_slice(), false),
        ("france2_eit300", france2.as_slice(), true),
    ] {
        group.throughput(Throughput::Bytes(data.len() as u64));
        group.bench_with_input(BenchmarkId::from_parameter(name), &arm_eit, |b, &armed| {
            b.iter(|| feed_capture(data, armed));
        });
    }
    if let Some(data) = eit_heavy {
        group.throughput(Throughput::Bytes(data.len() as u64));
        group.bench_function("france_tnt_si_eit300", |b| {
            b.iter(|| feed_capture(&data, true));
        });
    }
    group.finish();
}

criterion_group!(benches, bench_feed);
criterion_main!(benches);
