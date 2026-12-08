//! Choose output PIDs and programme numbers yourself, and read the damage and events back.
//!
//! Both fixtures carry programme 1 with the same PIDs. The first input is taken as it is; the
//! second has its programme renumbered to 2 and its video and audio PIDs pinned to `0x0300` and
//! `0x0301` through [`InputConfig::programme_overrides`] and [`InputConfig::pid_overrides`]. Every
//! [`Event`] and [`Damage`](broadcast_core::damage::Damage) the stage reports is printed.
//!
//! ```bash
//! cargo run -p ts-remux --example overrides_and_reports
//! ```

use std::collections::BTreeSet;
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
const PINNED_VIDEO: u16 = 0x0300;
const PINNED_AUDIO: u16 = 0x0301;
const INPUT_VIDEO: u16 = 0x0100;
const INPUT_AUDIO: u16 = 0x0101;
const INPUT_PROGRAMME: u16 = 1;
const OUTPUT_PROGRAMME: u16 = 2;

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
    let range = PidAllocator::new(Pid::try_new(0x0400)?, Pid::try_new(0x1EFF)?)?;
    let config = RemuxConfig::new(
        0x0001,
        Bitrate::bps(BITRATE_BPS).ok_or("bitrate")?,
        Pacing::Free,
        range,
        limits,
    );
    let mut remux = Remux::new(config)?;

    let first = InputConfig::new(
        Selection::Programmes(vec![INPUT_PROGRAMME]),
        Overflow::Backpressure,
    );
    let mut second = InputConfig::new(Selection::All, Overflow::Backpressure);
    second
        .programme_overrides
        .push((INPUT_PROGRAMME, OUTPUT_PROGRAMME));
    second
        .pid_overrides
        .push((Pid::try_new(INPUT_VIDEO)?, Pid::try_new(PINNED_VIDEO)?));
    second
        .pid_overrides
        .push((Pid::try_new(INPUT_AUDIO)?, Pid::try_new(PINNED_AUDIO)?));
    remux.add_input(InputId::new(0), first)?;
    remux.add_input(InputId::new(1), second)?;

    let mut files = Vec::new();
    for (index, path) in INPUTS.iter().enumerate() {
        files.push((
            InputId::new(u16::try_from(index)?),
            File::open(test_fixtures::path(path))?,
            false,
        ));
    }

    let mut seen_pids: BTreeSet<u16> = BTreeSet::new();
    let mut reports: Vec<String> = Vec::new();
    let mut damage_count = 0usize;
    let mut drain = |remux: &mut Remux| {
        while let Some(out) = remux.poll() {
            match out {
                Out::Packets { bytes, .. } => {
                    for pkt in bytes.chunks_exact(PACKET) {
                        seen_pids.insert(u16::from_be_bytes([pkt[1] & 0x1F, pkt[2]]));
                    }
                }
                Out::Damage(_) => damage_count += 1,
                Out::Event(event @ (Event::ProgrammeAdded { .. } | Event::PidMapped { .. })) => {
                    reports.push(format!("{event:?}"));
                }
                _ => {}
            }
        }
    };

    let mut buf = vec![0u8; READ_PACKETS * PACKET];
    loop {
        let want: Vec<InputId> = remux.starving().collect();
        if want.is_empty() {
            drain(&mut remux);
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
        drain(&mut remux);
    }
    remux.finish()?;
    drain(&mut remux);

    for line in &reports {
        println!("{line}");
    }
    println!("{damage_count} damage reports");
    assert!(seen_pids.contains(&PINNED_VIDEO) && seen_pids.contains(&PINNED_AUDIO));
    println!("pinned PIDs {PINNED_VIDEO:#06x} and {PINNED_AUDIO:#06x} are on the output");
    Ok(())
}
