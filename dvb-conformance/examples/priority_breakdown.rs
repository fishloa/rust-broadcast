//! Advanced: run the TR 101 290 monitor and break the findings down by
//! measurement priority and indicator — the shape of a real QoS report.
//!
//! Run with: `cargo run -p dvb-conformance --example priority_breakdown`

use core::time::Duration;
use dvb_conformance::{ConformanceEvent, ConformanceMonitor, Priority};
use mpeg_ts::reader::PacketReader;

/// Bytes one read asks the source for: this program's trade between syscall
/// cost and memory.
/// Bound on the monitor's wire-keyed tables: this program's choice.
const MAX_TRACKED_SI_KEYS: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(1024) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

const READ_CHUNK_LEN: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(1 << 20) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride:
/// this program's choice of how a capture is framed.
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);
use std::collections::BTreeMap;

const INTER_PACKET_US: u64 = 40;

fn main() {
    // Fixtures live in the workspace-shared `fixtures/` tree, not under a
    // sibling crate. A committed fixture that cannot be read is a bug, not a
    // reason to skip — so a missing/unreadable fixture is a hard failure.
    let path = test_fixtures::path("ts/m6-single.ts");
    let file = std::fs::File::open(&path).unwrap_or_else(|e| {
        panic!(
            "committed fixture {} could not be read: {e}",
            path.display()
        )
    });

    let mut monitor = ConformanceMonitor::new(MAX_TRACKED_SI_KEYS);
    let mut events: Vec<ConformanceEvent> = Vec::new();
    for (i, pkt) in PacketReader::new(file, READ_CHUNK_LEN, RESYNC).enumerate() {
        let pkt = pkt.unwrap_or_else(|e| panic!("fixture read failed: {e}"));
        let t = Duration::from_micros(i as u64 * INTER_PACKET_US);
        events.extend_from_slice(monitor.feed(&pkt, t));
    }

    let (mut p1, mut p2, mut p3) = (0u32, 0u32, 0u32);
    let mut by_indicator: BTreeMap<String, u32> = BTreeMap::new();
    for ev in &events {
        match ev.priority {
            Priority::First => p1 += 1,
            Priority::Second => p2 += 1,
            Priority::Third => p3 += 1,
            _ => {}
        }
        *by_indicator.entry(ev.indicator.to_string()).or_default() += 1;
    }

    let stats = monitor.stats();
    println!("== TR 101 290 report ({} packets) ==", stats.packets);
    println!("Priority 1 (must decode) : {p1}");
    println!("Priority 2 (recommended) : {p2}");
    println!("Priority 3 (application) : {p3}");
    if by_indicator.is_empty() {
        println!("\nno conformance events — stream is clean ✔");
    } else {
        println!("\nby indicator:");
        for (name, n) in &by_indicator {
            println!("  {name:<24} {n}");
        }
    }
}
