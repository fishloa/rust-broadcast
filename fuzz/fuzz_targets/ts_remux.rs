#![no_main]

use std::time::Duration;
use test_harness::values::nz;

use broadcast_core::stage::{Instant, Stage};
use libfuzzer_sys::fuzz_target;
use mpeg_ts::pid::Pid;
use ts_remux::{
    Bitrate, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux, RemuxConfig,
    RemuxLimits, Selection,
};

const PACKET: usize = 188;
const INPUTS: usize = 3;
const QUEUE: usize = 64;
const MAX_ROUNDS: usize = 256;
const BITRATES: [u64; 4] = [1_000_000, 9_999_999, 38_000_000, 200_000_000];
const STEP_MICROS: u64 = 5_000;

fn limits() -> RemuxLimits {
    RemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_queued_packets_per_input(nz(QUEUE))
        .with_max_displacement(Duration::from_millis(100))
        .with_startup_wait(Duration::from_millis(20))
        .with_pre_resolve_packets(QUEUE)
        .with_max_burst_packets(nz(32))
        .with_max_programmes(nz(8))
        .with_si_gate_capacity(nz(64))
        .with_max_si_queue_packets(nz(64))
        .with_pcr_max_interval(Duration::from_millis(100))
        .with_max_pending_reports(nz(64))
        .with_max_report_keys(256)
}

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let Some(first) = Pid::try_new(0x0100).ok() else {
        return;
    };
    let Some(last) = Pid::try_new(0x01FF).ok() else {
        return;
    };
    let Ok(alloc) = PidAllocator::new(first, last) else {
        return;
    };
    let Some(rate) = Bitrate::bps(BITRATES[usize::from(mode) % BITRATES.len()]) else {
        return;
    };
    let pacing = if mode & 0x04 == 0 {
        Pacing::Free
    } else {
        Pacing::Live
    };
    let cfg = RemuxConfig::new(u16::from(mode), rate, pacing, alloc, limits());
    let Ok(mut remux) = Remux::new(cfg) else {
        return;
    };
    let policies = [
        Overflow::Backpressure,
        Overflow::DropNewest,
        Overflow::DisconnectInput,
    ];
    for i in 0..INPUTS {
        let select = if (mode >> (3 + i)) & 1 == 0 {
            Selection::All
        } else {
            Selection::Programmes(vec![u16::from(mode) % 4, 1, 2])
        };
        let policy = policies[(usize::from(mode) + i) % policies.len()];
        let _ = remux.add_input(InputId::new(i as u16), InputConfig::new(select, policy));
    }
    let share = (rest.len() / INPUTS).max(PACKET);
    let streams: Vec<&[u8]> = rest.chunks(share).take(INPUTS).collect();
    let mut cursors = [0usize; INPUTS];
    let mut now = 0u64;
    for round in 0..MAX_ROUNDS {
        now += STEP_MICROS;
        let mut progressed = false;
        for (i, stream) in streams.iter().enumerate() {
            let take = PACKET * (1 + round % 5);
            let end = (cursors[i] + take).min(stream.len());
            let whole = end - cursors[i] - (end - cursors[i]) % PACKET;
            if whole == 0 {
                continue;
            }
            let chunk = &stream[cursors[i]..cursors[i] + whole];
            if remux
                .feed(
                    Fed {
                        input: InputId::new(i as u16),
                        bytes: chunk,
                    },
                    Instant::from_micros(now),
                )
                .is_ok()
            {
                cursors[i] += whole;
                progressed = true;
            }
            if round % 17 == 16 {
                remux.restart_input(InputId::new(i as u16));
            }
        }
        remux
            .on_deadline(Instant::from_micros(now))
            .expect("ts-remux acts on a deadline without failing");
        while let Some(out) = remux.poll() {
            if let Out::Packets { bytes, .. } = out {
                assert_eq!(bytes.len() % PACKET, 0);
            }
        }
        if !progressed && round > 8 {
            break;
        }
    }
    let _ = remux.finish();
    while let Some(out) = remux.poll() {
        if let Out::Packets { bytes, .. } = out {
            assert_eq!(bytes.len() % PACKET, 0);
        }
    }
});
