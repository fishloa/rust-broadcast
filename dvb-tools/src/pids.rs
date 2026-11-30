//! `dvb-tools pids <file.ts>` — PID table + bitrate estimate.
//!
//! For each aligned 188-byte packet, parses the TS header and tallies packets
//! per PID. The bitrate is estimated from the PCRs carried in adaptation
//! fields: difference_in_packets × 188 × 8, scaled by 27 MHz /
//! delta_pcr_27mhz.
//!
//! PCR is the *Program Clock Reference* (ISO/IEC 13818-1 §2.4.3.5). The
//! bitrate over the file is a lower-bound estimate — accurate to a single
//! constant bitrate carry; useful as a sanity check, not a measurement.
use std::collections::HashMap;
use std::process::ExitCode;

use mpeg_ts::bitrate::PcrBitrateEstimator;
use mpeg_ts::ts::TsPacket;

use crate::util::PacketReader;

/// Bits in one megabit, converting bits per second to Mbit/s.
const BITS_PER_MEGABIT: f64 = 1_000_000.0;

/// Scale factor converting a packet share to a percentage.
const PERCENT_SCALE: f64 = 100.0;

/// One per-PID row in the output table.
#[derive(Clone)]
struct PidRow {
    /// 13-bit PID value.
    pid: u16,
    /// Number of packets observed on this PID.
    packets: u64,
}

pub fn run(path: &str) -> ExitCode {
    let mut packets = match PacketReader::open(path, "dvb-tools pids") {
        Ok(p) => p,
        Err(code) => return code,
    };

    let mut counts: HashMap<u16, u64> = HashMap::new();
    let mut total_packets: u64 = 0;
    let mut estimator = PcrBitrateEstimator::new();

    for (idx, packet) in packets.by_ref().enumerate() {
        total_packets = idx as u64 + 1;
        let Ok(parsed) = TsPacket::parse(&packet) else {
            continue;
        };
        let pid = parsed.header.pid;
        *counts.entry(pid.value()).or_insert(0) += 1;

        if let Some(Ok(af)) = parsed.adaptation_field()
            && let Some(pcr) = af.pcr
        {
            let Ok(clock) = pcr.to_clock27() else {
                continue;
            };
            let pcr_27 = clock.ticks();
            estimator.push(pid, total_packets, pcr_27);
        }
    }

    if let Err(code) = packets.finish() {
        return code;
    }

    if total_packets == 0 {
        eprintln!("dvb-tools pids: no packets found");
        return ExitCode::SUCCESS;
    }

    let mut rows: Vec<PidRow> = counts
        .into_iter()
        .map(|(pid, packets)| PidRow { pid, packets })
        .collect();
    rows.sort_by(|a, b| b.packets.cmp(&a.packets).then(a.pid.cmp(&b.pid)));

    for row in &rows {
        let pct = (row.packets as f64) * PERCENT_SCALE / (total_packets as f64);
        println!(
            "pid=0x{:04X}  packets={}  {:.2}%",
            row.pid, row.packets, pct
        );
    }

    let pcr_label = match estimator.best() {
        Some(best) => format!(
            "{:.2} Mbit/s (PCR from pid 0x{:04X})",
            best.bits_per_second() / BITS_PER_MEGABIT,
            best.pid().value()
        ),
        None => "n/a (<=1 PCR seen)".to_string(),
    };
    eprintln!("-- total_packets={total_packets}  bitrate={pcr_label}");
    ExitCode::SUCCESS
}
