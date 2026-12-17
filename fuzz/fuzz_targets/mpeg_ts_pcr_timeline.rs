#![no_main]

use libfuzzer_sys::fuzz_target;
use mpeg_ts::pcr::PcrTimeline;
use mpeg_ts::pid::Pid;

const PID_WIDTH: usize = 2;
const PACKET_SIZE: usize = 188;

fuzz_target!(|data: &[u8]| {
    let Some((pid_bytes, packets)) = data.split_first_chunk::<PID_WIDTH>() else {
        return;
    };
    let pcr_pid = Pid::from_wire_masked(u16::from_be_bytes(*pid_bytes));
    let mut timeline = PcrTimeline::new(pcr_pid);
    let mut last: Option<i128> = None;
    let mut pos = 0u64;
    for packet in packets.chunks_exact(PACKET_SIZE) {
        timeline.push(packet);
        for at in [pos, timeline.ingested().saturating_sub(1)] {
            if let Some(time) = timeline.time(at) {
                if let Some(previous) = last {
                    assert!(time >= previous, "PCR timeline went backwards: {previous} -> {time}");
                }
                last = Some(time);
            }
        }
        pos = timeline.ingested();
    }
});
