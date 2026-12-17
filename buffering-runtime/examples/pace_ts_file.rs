//! Pace a live TS file on its own PCR timeline, without any I/O in the pacer.
//!
//! The caller reads 188-byte packets, extracts the PCR, and releases each
//! packet at the decision's `Instant`. A real sender reads the packets as they
//! arrive; this example simulates that arrival clock by moving `now` to each
//! PCR's own time, so the whole file is not handed over at one instant (which
//! would exceed `max_anchor_offset` and re-anchor). It only prints the
//! decisions.
//!
//! ```text
//! cargo run -p buffering-runtime --example pace_ts_file [-- <file.ts>]
//! ```

use std::fs::File;
use std::io::Read;

use broadcast_common::clock33::{Clock27, PCR_HZ, pcr_forward_distance};
use broadcast_core::stage::Instant;
use broadcast_core::units::NANOS_PER_SEC;
use buffering_runtime::pacer::{PacerConfig, PcrPacer};
use mpeg_ts::ts::TsPacket;

const PACKET_LEN: usize = 188;
const DEFAULT_CAPTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../fixtures/ts/aac-5-1-640k.ts"
);

fn arrival(start: Instant, first: Clock27, pcr: Clock27) -> Option<Instant> {
    let ticks = u128::from(pcr_forward_distance(first.ticks(), pcr.ticks()));
    let nanos = u64::try_from(ticks * u128::from(NANOS_PER_SEC) / u128::from(PCR_HZ)).ok()?;
    start.checked_add(core::time::Duration::from_nanos(nanos))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().unwrap_or_else(|| DEFAULT_CAPTURE.into());
    let mut input = File::open(path)?;
    let config = PacerConfig::for_profile(broadcast_core::Profile::Server);
    let mut pacer = PcrPacer::new(config)?;
    let start = Instant::after_epoch(core::time::Duration::ZERO);
    let mut now = start;
    let mut first = None;
    let mut packet = [0u8; PACKET_LEN];
    let mut count = 0u64;
    while input.read_exact(&mut packet).is_ok() {
        let pcr = TsPacket::parse(&packet)
            .ok()
            .and_then(|packet| packet.adaptation_field())
            .and_then(|field| field.ok())
            .and_then(|field| field.pcr)
            .map(|pcr| pcr.to_clock27())
            .transpose()?;
        if let Some(pcr) = pcr {
            let first = *first.get_or_insert(pcr);
            now = arrival(start, first, pcr).ok_or("PCR span overflows the clock")?;
        }
        let release = pacer.observe(pcr, now);
        if let Some(event) = release.event() {
            println!("packet {count}: {} -> {:?}", event.name(), release.at());
        }
        count += 1;
    }
    println!("paced {} packets; {:?}", count, pacer.stats());
    Ok(())
}
