//! Tighten the TR 101 290 thresholds with `Config`, run the monitor over a
//! capture and print the per-indicator counts.
//!
//! Run with: `cargo run -p dvb-conformance --example custom_config`

use core::time::Duration;
use dvb_conformance::repetition::RepetitionTable;
use dvb_conformance::{Config, ConformanceMonitor};
use mpeg_ts::reader::PacketReader;

/// Bound on the monitor's wire-keyed tables: this program's choice.
const MAX_TRACKED_SI_KEYS: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(1024) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

/// Bytes one read asks the source for: this program's trade between syscall
/// cost and memory.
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

/// Nominal packet spacing for the arrival clock this program synthesises.
const INTER_PACKET_US: u64 = 40;

/// This program's stricter PAT repetition limit.
const PAT_LIMIT: Duration = Duration::from_millis(200);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!(
        "standard minimum SI section gap: {:?}",
        RepetitionTable::STANDARD.minimum
    );

    let mut config = Config::for_profile(broadcast_core::Profile::Headend)
        .with_max_tracked_si_keys(MAX_TRACKED_SI_KEYS);
    config.pat_max_interval = PAT_LIMIT;
    let mut monitor = ConformanceMonitor::with_config(config);

    let file = std::fs::File::open(test_fixtures::path("ts/m6-single.ts"))?;
    for (i, packet) in PacketReader::new(file, READ_CHUNK_LEN, RESYNC).enumerate() {
        let t = Duration::from_micros(i as u64 * INTER_PACKET_US);
        monitor.feed(&packet?, t);
    }

    println!("packets analysed: {}", monitor.stats().packets);
    for count in monitor.indicator_counts() {
        println!(
            "{} ({}, clause {}): {}",
            count.indicator, count.priority, count.clause, count.count
        );
    }
    Ok(())
}
