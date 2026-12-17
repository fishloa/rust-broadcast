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
//! cargo run -p buffering-runtime --example pace_ts_file -- fixtures/ts/aac-5-1-640k.ts
//! ```
//!
//! Without a file it paces a synthetic PCR timeline instead.
//!
//! ```text
//! cargo run -p buffering-runtime --example pace_ts_file
//! ```

use std::fs::File;
use std::io::Read;

use broadcast_common::clock33::{Clock27, PCR_HZ, pcr_forward_distance};
use broadcast_core::stage::Instant;
use broadcast_core::units::NANOS_PER_SEC;
use buffering_runtime::pacer::{PacerConfig, PcrPacer};
use mpeg_ts::ts::TsPacket;

const PACKET_LEN: usize = 188;
const SYNTHETIC_PCRS: u64 = 100;
const SYNTHETIC_GAP_TICKS: u64 = 40 * 27_000;
const PACKETS_PER_PCR: u64 = 10;

struct Feed {
    pacer: PcrPacer,
    start: Instant,
    now: Instant,
    first: Option<Clock27>,
    count: u64,
}

impl Feed {
    fn packet(&mut self, pcr: Option<Clock27>) -> Result<(), &'static str> {
        if let Some(pcr) = pcr {
            let first = *self.first.get_or_insert(pcr);
            let ticks = u128::from(pcr_forward_distance(first.ticks(), pcr.ticks()));
            let nanos = u64::try_from(ticks * u128::from(NANOS_PER_SEC) / u128::from(PCR_HZ))
                .map_err(|_| "PCR span overflows the clock")?;
            self.now = self
                .start
                .checked_add(core::time::Duration::from_nanos(nanos))
                .ok_or("PCR span overflows the clock")?;
        }
        let release = self.pacer.observe(pcr, self.now);
        if let Some(event) = release.event() {
            println!(
                "packet {}: {} -> {:?}",
                self.count,
                event.name(),
                release.at()
            );
        }
        self.count += 1;
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = PacerConfig::for_profile(broadcast_core::Profile::Server);
    let start = Instant::after_epoch(core::time::Duration::ZERO);
    let mut feed = Feed {
        pacer: PcrPacer::new(config)?,
        start,
        now: start,
        first: None,
        count: 0,
    };
    match std::env::args_os().nth(1) {
        Some(path) => {
            let mut input = File::open(path)?;
            let mut packet = [0u8; PACKET_LEN];
            while input.read_exact(&mut packet).is_ok() {
                let pcr = TsPacket::parse(&packet)
                    .ok()
                    .and_then(|packet| packet.adaptation_field())
                    .and_then(|field| field.ok())
                    .and_then(|field| field.pcr)
                    .map(|pcr| pcr.to_clock27())
                    .transpose()?;
                feed.packet(pcr)?;
            }
        }
        None => {
            println!("no TS file given: pacing a synthetic 40 ms PCR timeline");
            for index in 0..SYNTHETIC_PCRS {
                let pcr = Clock27::from_27mhz_wrapping(index * SYNTHETIC_GAP_TICKS);
                feed.packet(Some(pcr))?;
                for _ in 1..PACKETS_PER_PCR {
                    feed.packet(None)?;
                }
            }
        }
    }
    println!("paced {} packets; {:?}", feed.count, feed.pacer.stats());
    Ok(())
}
