//! Use the individual TR 101 290 rules without the monitor: the sync byte
//! check, the continuity counter tracker and the PCR step judgement.
//!
//! Run with: `cargo run -p dvb-conformance --example rules_standalone`

use core::time::Duration;
use dvb_conformance::rules::{
    CcObservation, ContinuityCounterTracker, PtsRepetitionTracker, pcr_discontinuity,
    sync_byte_error,
};
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::TS_PACKET_SIZE;

/// 90 kHz ticks in 900 ms.
const PTS_TICKS_900_MS: u64 = 81_000;

/// 900 ms as a duration.
const MS_900: Duration = Duration::from_millis(900);

const VIDEO_PID: Pid = Pid::from_const(0x0100);

/// 27 MHz PCR ticks in 250 ms.
const PCR_TICKS_250_MS: u64 = 27_000_000 / 4;

/// A payload-only packet on `VIDEO_PID` carrying continuity counter `cc`.
fn packet(cc: u8) -> [u8; TS_PACKET_SIZE] {
    let mut raw = [0xFFu8; TS_PACKET_SIZE];
    raw[..4].copy_from_slice(&[0x47, 0x01, 0x00, 0x10 | cc]);
    raw
}

fn main() {
    let good = packet(0);
    println!("sync byte error: {}", sync_byte_error(&good));
    println!("sync byte error on 0x46: {}", sync_byte_error(&[0x46]));

    let mut tracker = ContinuityCounterTracker::new();
    for cc in [0u8, 1, 3] {
        let raw = packet(cc);
        let verdict = tracker.observe(VIDEO_PID, CcObservation::new(cc, true, false, &raw));
        println!("cc={cc}: {verdict} (error: {})", verdict.is_error());
    }

    let step = pcr_discontinuity(0, PCR_TICKS_250_MS, false);
    println!("PCR step of 250 ms: {step}");

    let mut pts = PtsRepetitionTracker::new();
    pts.observe(Some(0), Duration::ZERO);
    let late = pts.observe(Some(PTS_TICKS_900_MS), MS_900);
    println!("PTS repetition violated after 900 ms: {late}");
}
