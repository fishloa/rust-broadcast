//! Pace a live TS file on its own PCR timeline, without any I/O in the pacer.
//!
//! The caller reads 188-byte packets, extracts the PCR, and releases each
//! packet at the decision's `Instant`. This example only prints the decisions.
//!
//! ```text
//! cargo run -p buffering-runtime --example pace_ts_file -- fixtures/ts/aac-5-1-640k.ts
//! ```

use std::fs::File;
use std::io::Read;

use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{PacerConfig, PcrPacer};
use mpeg_ts::ts::TsPacket;

const PACKET_LEN: usize = 188;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or("pass a TS file path")?;
    let mut input = File::open(path)?;
    let config = PacerConfig::for_profile(broadcast_core::Profile::Server);
    let mut pacer = PcrPacer::new(config)?;
    let now = Instant::after_epoch(core::time::Duration::ZERO);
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
        let release = pacer.observe(pcr, now);
        if let Some(event) = release.event() {
            println!("packet {count}: {} -> {:?}", event.name(), release.at());
        }
        count += 1;
    }
    println!("paced {} packets; {:?}", count, pacer.stats());
    Ok(())
}
