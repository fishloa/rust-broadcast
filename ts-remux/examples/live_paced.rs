//! Live pacing on a caller-supplied clock: slot `k` leaves when the clock reaches its time.
//!
//! The library reads no clock. This example plays the host: it advances a simulated clock in 10 ms
//! steps, feeds a capture, and prints how many packets each step released and when the stage next
//! needs waking. A real host would sleep until `next_deadline()`.
//!
//! ```bash
//! cargo run -p ts-remux --example live_paced
//! ```

use std::fs::File;
use std::io::Read;
use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use mpeg_ts::pid::Pid;
use ts_remux::{
    Bitrate, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux, RemuxConfig,
    RemuxLimits, Selection,
};

const INPUT: &str = "ts/france2.ts";
const PACKET: usize = 188;
const FEED_PACKETS: usize = 64;
const BITRATE_BPS: u64 = 20_000_000;
const STEP_MICROS: u64 = 10_000;
const STEPS: u64 = 20;
const BOOT_MICROS: u64 = 1_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let limits = RemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_queued_packets_per_input(test_harness::values::nz(8192))
        .with_max_displacement(Duration::from_millis(200))
        .with_startup_wait(Duration::from_millis(500))
        .with_pre_resolve_packets(8192)
        .with_max_burst_packets(test_harness::values::nz(512))
        .with_max_programmes(test_harness::values::nz(16))
        .with_si_gate_capacity(test_harness::values::nz(1024))
        .with_max_si_queue_packets(test_harness::values::nz(1024))
        .with_pcr_max_interval(Duration::from_millis(100))
        .with_max_pending_reports(test_harness::values::nz(1024))
        .with_max_report_keys(256);
    let range = PidAllocator::new(Pid::try_new(0x0100)?, Pid::try_new(0x1EFF)?)?;
    let config = RemuxConfig::new(
        0x0001,
        Bitrate::bps(BITRATE_BPS).ok_or("bitrate")?,
        Pacing::Live,
        range,
        limits,
    );
    let mut remux = Remux::new(config)?;
    remux.add_input(
        InputId::new(0),
        InputConfig::new(Selection::All, Overflow::DropNewest),
    )?;
    let mut file = File::open(test_fixtures::path(INPUT))?;
    let mut buf = vec![0u8; FEED_PACKETS * PACKET];

    let mut now = BOOT_MICROS;
    let mut released = 0u64;
    let mut started_at = None;
    while started_at.is_none() {
        let n = file.read(&mut buf)?;
        remux.feed(
            Fed {
                input: InputId::new(0),
                bytes: &buf[..n - n % PACKET],
            },
            Instant::from_micros(now),
        )?;
        while let Some(out) = remux.poll() {
            if matches!(out, Out::Event(ts_remux::Event::Started)) {
                started_at = Some(now);
            }
            if let Out::Packets { bytes, .. } = out {
                released += (bytes.len() / PACKET) as u64;
            }
        }
    }
    let base = started_at.ok_or("never started")?;
    for step in 1..=STEPS {
        now = base + step * STEP_MICROS;
        let n = file.read(&mut buf)?;
        if n >= PACKET && remux.queued(InputId::new(0)).unwrap_or(0) < 4096 {
            remux.feed(
                Fed {
                    input: InputId::new(0),
                    bytes: &buf[..n - n % PACKET],
                },
                Instant::from_micros(now),
            )?;
        }
        remux.on_deadline(Instant::from_micros(now))?;
        let before = released;
        while let Some(out) = remux.poll() {
            if let Out::Packets { bytes, .. } = out {
                released += (bytes.len() / PACKET) as u64;
            }
        }
        let wake = remux
            .next_deadline()
            .map(|t| t.as_micros() - base)
            .unwrap_or_default();
        println!(
            "t = {:>3} ms: {:>4} packets released, next wake at {wake} us",
            step * 10,
            released - before
        );
    }
    println!(
        "{released} packets in {} ms = {} bit/s",
        STEPS * 10,
        released * 1504 * 1000 / (STEPS * 10)
    );
    Ok(())
}
