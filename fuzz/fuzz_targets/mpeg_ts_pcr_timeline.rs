#![no_main]

use core::time::Duration;

use libfuzzer_sys::fuzz_target;
use mpeg_ts::pcr::PcrTimeline;
use mpeg_ts::pid::Pid;

const PID_WIDTH: usize = 2;
const STEP_WIDTH: usize = 2;
const PACKET_SIZE: usize = 188;
const PROBES_PER_PACKET: u64 = 4;

fuzz_target!(|data: &[u8]| {
    let Some((pid_bytes, rest)) = data.split_first_chunk::<PID_WIDTH>() else {
        return;
    };
    let Some((step_bytes, packets)) = rest.split_first_chunk::<STEP_WIDTH>() else {
        return;
    };
    let pcr_pid = Pid::from_wire_masked(u16::from_be_bytes(*pid_bytes));
    let max_step = Duration::from_millis(u64::from(u16::from_be_bytes(*step_bytes)));
    let mut timeline = PcrTimeline::new(pcr_pid, max_step);
    let mut previous_start = 0u64;
    for packet in packets.chunks_exact(PACKET_SIZE) {
        let start = timeline.ingested();
        let mut events = 0usize;
        timeline.push(packet, |_| events += 1);
        assert!(events <= 1, "one event per packet at most");
        assert_eq!(timeline.time_at(timeline.ingested() + 1), None);
        let step = (timeline.ingested() - previous_start) / PROBES_PER_PACKET;
        let mut last: Option<i128> = None;
        let mut known = false;
        for k in 0..=PROBES_PER_PACKET {
            let pos = (previous_start + k * step).min(timeline.ingested());
            match timeline.time_at(pos) {
                Some(time) => {
                    if let Some(before) = last {
                        assert!(time >= before, "time_at went backwards in pos: {before} -> {time}");
                    }
                    last = Some(time);
                    known = true;
                }
                None => assert!(!known, "time_at is None only for a prefix of the window"),
            }
        }
        previous_start = start;
    }
});
