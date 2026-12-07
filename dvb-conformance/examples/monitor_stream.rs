//! Basic: run the TR 101 290 conformance monitor over a capture and print the
//! headline stats.
//!
//! Run with: `cargo run -p dvb-conformance --example monitor_stream`
//!
//! Reads the committed `m6-single.ts` fixture from the workspace-shared
//! `fixtures/` tree at runtime, in bounded chunks — the capture is never held
//! whole.

use core::time::Duration;
use dvb_conformance::ConformanceMonitor;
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

const INTER_PACKET_US: u64 = 40; // ~nominal spacing for the timing checks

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
    let mut total_events = 0usize;
    for (i, pkt) in PacketReader::new(file, READ_CHUNK_LEN, RESYNC).enumerate() {
        let pkt = pkt.unwrap_or_else(|e| panic!("fixture read failed: {e}"));
        let t = Duration::from_micros(i as u64 * INTER_PACKET_US);
        total_events += monitor.feed(&pkt, t).len();
    }

    let stats = monitor.stats();
    println!("packets analysed : {}", stats.packets);
    println!("in sync          : {}", stats.in_sync);
    println!("events raised    : {total_events}");
}
