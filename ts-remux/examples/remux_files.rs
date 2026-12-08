//! Remultiplex two captures into one constant-bitrate MPTS and print what happened.
//!
//! The two fixtures use the same PIDs, `program_number` and `transport_stream_id`, so the second
//! input's PIDs are moved by the allocator. Files are read in bounded chunks; the output is counted,
//! not kept.
//!
//! ```bash
//! cargo run -p ts-remux --example remux_files
//! ```

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use mpeg_ts::pid::Pid;
use ts_remux::{
    Bitrate, Event, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux,
    RemuxConfig, RemuxLimits, Selection,
};

const INPUTS: [&str; 2] = ["ts/gulli-opengop.ts", "ts/h264-aac-40s.ts"];
const PACKET: usize = 188;
const READ_PACKETS: usize = 64;
const BITRATE_BPS: u64 = 38_000_000;
const NULL_PID: u16 = 0x1FFF;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let limits = RemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_queued_packets_per_input(test_harness::values::nz(8192))
        .with_max_displacement(Duration::from_millis(200))
        .with_startup_wait(Duration::ZERO)
        .with_pre_resolve_packets(8192)
        .with_max_burst_packets(test_harness::values::nz(256))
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
        Pacing::Free,
        range,
        limits,
    );
    let mut remux = Remux::new(config)?;
    let mut files = Vec::new();
    for (index, path) in INPUTS.iter().enumerate() {
        let id = InputId::new(u16::try_from(index)?);
        remux.add_input(id, InputConfig::new(Selection::All, Overflow::Backpressure))?;
        files.push((id, File::open(test_fixtures::path(path))?, false));
    }

    let mut per_pid: BTreeMap<u16, u64> = BTreeMap::new();
    let mut moved = Vec::new();
    let mut buf = vec![0u8; READ_PACKETS * PACKET];
    let mut drain = |remux: &mut Remux, per_pid: &mut BTreeMap<u16, u64>| {
        while let Some(out) = remux.poll() {
            match out {
                Out::Packets { bytes, .. } => {
                    for pkt in bytes.chunks_exact(PACKET) {
                        *per_pid
                            .entry(u16::from_be_bytes([pkt[1] & 0x1F, pkt[2]]))
                            .or_default() += 1;
                    }
                }
                Out::Event(Event::PidMapped { input, from, to }) if from != to => {
                    moved.push((input, from, to));
                }
                _ => {}
            }
        }
    };
    loop {
        let want: Vec<InputId> = remux.starving().collect();
        if want.is_empty() {
            drain(&mut remux, &mut per_pid);
            if remux.starving().next().is_none() {
                break;
            }
            continue;
        }
        for id in want {
            let (_, file, done) = &mut files[usize::from(id.get())];
            let n = if *done { 0 } else { file.read(&mut buf)? };
            let whole = n - n % PACKET;
            if whole == 0 {
                *done = true;
                remux.finish_input(id);
            } else {
                remux.feed(
                    Fed {
                        input: id,
                        bytes: &buf[..whole],
                    },
                    Instant::ZERO,
                )?;
            }
        }
        drain(&mut remux, &mut per_pid);
    }
    remux.finish()?;
    drain(&mut remux, &mut per_pid);

    let total: u64 = per_pid.values().sum();
    println!(
        "{total} packets at {BITRATE_BPS} bit/s, {} null",
        per_pid.get(&NULL_PID).copied().unwrap_or(0)
    );
    for (pid, count) in per_pid.iter().filter(|(p, _)| **p != NULL_PID) {
        println!("  PID {pid:#06x}: {count}");
    }
    for (input, from, to) in &moved {
        println!("input {} PID {from} moved to {to}", input.get());
    }
    assert!(!moved.is_empty(), "the colliding PIDs were remapped");
    Ok(())
}
