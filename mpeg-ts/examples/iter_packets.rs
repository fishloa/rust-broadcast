//! Walk a TS file packet by packet, printing typed field accessors.
//!
//! Demonstrates the [`ScramblingControl`] and [`AdaptationFieldControl`] typed
//! enums while reading the capture through [`PacketReader`], which frames the
//! packets in bounded memory instead of loading the file whole.
//!
//! Run with:
//!   cargo run -p mpeg-ts --example iter_packets
//!   cargo run -p mpeg-ts --example iter_packets -- path/to/stream.ts

use std::collections::HashMap;
use std::env;
use std::fs::File;

use mpeg_ts::reader::PacketReader;

/// Bytes one read asks the source for: this program's trade between syscall
/// cost and memory.
const READ_CHUNK_LEN: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(1 << 20) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride:
/// this program's choice of how a capture is framed.
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::new(
    match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    },
    &mpeg_ts::resync::PacketStride::ALL,
    mpeg_ts::resync::Unlocked::KeepWindow,
);
use mpeg_ts::resync::TsResync;
use mpeg_ts::ts::{ScramblingControl, TsPacket};

fn main() {
    let path = env::args().nth(1).unwrap_or_else(|| {
        test_fixtures::path("ts/m6-single.ts")
            .to_string_lossy()
            .into_owned()
    });

    let file = File::open(&path).unwrap_or_else(|e| {
        eprintln!("error: cannot read {path}: {e}");
        std::process::exit(1);
    });

    let mut resync = TsResync::new(RESYNC);
    let mut total = 0u64;
    let mut scrambled = 0u64;
    let mut pid_counts: HashMap<u16, u64> = HashMap::new();

    for packet in PacketReader::new(file, READ_CHUNK_LEN, RESYNC) {
        let raw = packet.unwrap_or_else(|e| {
            eprintln!("error: cannot read {path}: {e}");
            std::process::exit(1);
        });
        let Ok(pkt) = TsPacket::parse(&raw) else {
            continue;
        };
        let aligned = resync.feed(&raw);
        assert!(aligned.contains(&raw), "a parsed packet must be aligned");
        total += 1;
        let hdr = &pkt.header;
        *pid_counts.entry(hdr.pid.value()).or_insert(0) += 1;

        let sc = hdr.scrambling;
        let afc = hdr.adaptation_field_control;

        if sc != ScramblingControl::NotScrambled {
            scrambled += 1;
        }

        if total <= 5 || hdr.pusi {
            println!(
                "pkt {:>6}: pid=0x{:04X} cc={:2} scrambling={} afc={}",
                total,
                hdr.pid.value(),
                hdr.continuity_counter,
                sc,
                afc,
            );
        }
    }

    let clear = total - scrambled;
    println!("\n--- summary ---");
    println!("total packets : {total}");
    println!("clear packets : {clear}");
    println!("scrambled pkts: {scrambled}");
    println!("distinct PIDs : {}", pid_counts.len());

    if total == 0 {
        eprintln!("warning: no packets found in {path}");
        std::process::exit(1);
    }
}
